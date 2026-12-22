//! `muster setup claude`: shows the Claude Code hooks muster needs and writes them only after a yes (FR-16).

use crate::json::{self, Value};
use std::io::{BufRead, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const INPUT_NOTIFICATIONS: &str =
    "permission_prompt|elicitation_dialog|elicitation_url_dialog|agent_needs_input";

const EVENTS: &[(&str, &str)] = &[
    ("UserPromptSubmit", "working"),
    ("PreToolUse", "working"),
    ("PostToolUse", "working"),
    ("PermissionRequest", "blocked"),
    ("Notification", "blocked"),
    ("Stop", "done"),
];

pub const SCRIPT: &str = r#"#!/bin/sh
# Tells muster what this agent session is doing. Does nothing outside muster.
[ -n "$MUSTER" ] || exit 0
p=$PPID
while [ "${p:-0}" -gt 1 ]; do
  t=$(ps -o tty= -p "$p" 2>/dev/null | tr -d ' ')
  case "$t" in
    '' | '?') p=$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ') ;;
    *)
      printf '\033]7717;state=%s\007' "$1" > "/dev/$t"
      exit 0
      ;;
  esac
done
exit 0
"#;

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| "HOME is not set".to_string())
}

fn command(script: &Path, state: &str) -> String {
    format!(
        "sh '{}' {state}",
        script.to_string_lossy().replace('\'', "'\\''")
    )
}

fn has_command(group: &Value, cmd: &str) -> bool {
    let Value::Object(fields) = group else {
        return false;
    };
    let Some((_, Value::Array(entries))) = fields.iter().find(|(k, _)| k == "hooks") else {
        return false;
    };
    entries.iter().any(|e| {
        let Value::Object(props) = e else {
            return false;
        };
        props
            .iter()
            .any(|(k, v)| k == "command" && matches!(v,Value::Str(s) if s==cmd))
    })
}

/// Adds muster's hooks to the settings. Returns false when they were all there already.
const CODEX: &[(&str, &str)] = &[
    ("SessionStart", "unknown"),
    ("UserPromptSubmit", "working"),
    ("PermissionRequest", "blocked"),
    ("PostToolUse", "working"),
    ("Stop", "done"),
    ("Interrupt", "unknown"),
    ("SessionEnd", "unknown"),
];
fn add_hooks(events: &[(&str, &str)], settings: &mut Value, script: &Path) -> Result<bool, String> {
    let Value::Object(root) = settings else {
        return Err("settings.json is not an object".into());
    };
    if !root.iter().any(|(k, _)| k == "hooks") {
        root.push(("hooks".into(), Value::Object(Vec::new())));
    }
    let Some((_, Value::Object(hooks))) = root.iter_mut().find(|(k, _)| k == "hooks") else {
        return Err("\"hooks\" in settings.json is not an object".into());
    };
    let mut changed = false;
    for (event, state) in events {
        if !hooks.iter().any(|(k, _)| k == event) {
            hooks.push((event.to_string(), Value::Array(Vec::new())));
        }
        let Some((_, Value::Array(groups))) = hooks.iter_mut().find(|(k, _)| k == event) else {
            return Err(format!("\"hooks.{event}\" in settings.json is not a list"));
        };
        let cmd = command(script, state);
        let installed = groups.iter().any(|g| has_command(g, &cmd));
        let hook = Value::Object(vec![
            ("type".into(), Value::Str("command".into())),
            ("command".into(), Value::Str(cmd)),
        ]);
        let mut group = vec![("hooks".into(), Value::Array(vec![hook]))];
        if *event == "Notification" {
            // Only migrate the standalone group created by older versions.
            let old = Value::Object(group.clone());
            group.push(("matcher".into(), Value::Str(INPUT_NOTIFICATIONS.into())));
            for existing in groups.iter_mut().filter(|g| **g == old) {
                *existing = Value::Object(group.clone());
                changed = true;
            }
        }
        if installed {
            continue;
        }
        groups.push(Value::Object(group));
        changed = true;
    }
    Ok(changed)
}

/// Lines only in `new` are marked `+`, lines only in `old` are marked `-`.
pub fn diff(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, String::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push_str(&format!("  {}\n", a[i]));
            (i, j) = (i + 1, j + 1);
        } else if j < b.len() && (i == a.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            out.push_str(&format!("+ {}\n", b[j]));
            j += 1;
        } else {
            out.push_str(&format!("- {}\n", a[i]));
            i += 1;
        }
    }
    out
}

fn save(path: &Path, text: &str, mode: u32) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir);
    }
    let tmp = path.with_extension("muster-tmp");
    let _ = std::fs::remove_file(&tmp);
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

pub fn install(
    codex: bool,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<String, String> {
    let home = home()?;
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let script = config.join("muster").join(if codex {
        "codex-status.sh"
    } else {
        "claude-status.sh"
    });
    let dir = std::env::var_os(if codex {
        "CODEX_HOME"
    } else {
        "CLAUDE_CONFIG_DIR"
    })
    .map(PathBuf::from)
    .filter(|p| p.is_absolute())
    .unwrap_or_else(|| home.join(if codex { ".codex" } else { ".claude" }));
    let settings_path = dir.join(if codex { "hooks.json" } else { "settings.json" });
    if std::fs::symlink_metadata(&settings_path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "{} is a symbolic link; add the hooks to the file it points to",
            settings_path.display()
        ));
    }
    let old = match std::fs::read_to_string(&settings_path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", settings_path.display())),
    };
    let mut settings = if old.trim().is_empty() {
        Value::Object(Vec::new())
    } else {
        json::parse(&old).map_err(|e| format!("{}: {e}", settings_path.display()))?
    };
    let hooks_changed = add_hooks(if codex { CODEX } else { EVENTS }, &mut settings, &script)?;
    let script_changed = std::fs::read_to_string(&script).map_or(true, |t| t != SCRIPT);
    if !hooks_changed && !script_changed {
        return Ok(if codex {
            "Codex is already set up for muster."
        } else {
            "Claude Code is already set up for muster."
        }
        .into());
    }
    let new = json::pretty(&settings);
    let w =
        |out: &mut dyn Write, text: &str| out.write_all(text.as_bytes()).map_err(|e| e.to_string());
    if script_changed {
        w(out, &format!("New file {}:\n\n", script.display()))?;
        w(
            out,
            &SCRIPT
                .lines()
                .map(|l| format!("+ {l}\n"))
                .collect::<String>(),
        )?;
        w(out, "\n")?;
    }
    if codex && hooks_changed {
        w(
            out,
            &format!("Add status hooks in {}\n", settings_path.display()),
        )?;
        for (event, state) in CODEX {
            w(out, &format!("{event} -> {}\n", command(&script, state)))?;
        }
    } else if hooks_changed {
        w(
            out,
            &format!(
                "Changes to {}:\n\n{}\n",
                settings_path.display(),
                diff(&old, &new)
            ),
        )?;
    }
    w(out, "Write these changes? [y/N] ")?;
    out.flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    input.read_line(&mut answer).map_err(|e| e.to_string())?;
    if !matches!(answer.trim(), "y" | "Y" | "yes") {
        return Ok("Nothing was changed.".into());
    }
    if std::fs::read_to_string(&settings_path).unwrap_or_default() != old {
        return Err(format!(
            "{} changed while you were deciding; nothing was written, run the command again",
            settings_path.display()
        ));
    }
    if script_changed {
        save(&script, SCRIPT, 0o600)?;
    }
    if hooks_changed {
        if !old.is_empty() {
            save(
                &settings_path.with_extension("json.before-muster"),
                &old,
                0o600,
            )?;
        }
        save(&settings_path, &new, 0o600)?;
    }
    if codex {
        return Ok("Restart Codex and review the new hooks with /hooks.".into());
    }
    Ok("Done. Restart Claude Code sessions to pick up the hooks.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ns_01_codex_preserves_existing_hooks() {
        let mut v = json::parse(r#"{"hooks":{"Stop":[{"other":true}]}}"#).unwrap();
        let path = Path::new("/tmp/a'b");
        assert_eq!(add_hooks(CODEX, &mut v, path), Ok(true));
        assert_eq!(add_hooks(CODEX, &mut v, path), Ok(false));
        let result = json::pretty(&v);
        assert!(
            result.contains("other")
                && result.contains("PermissionRequest")
                && !result.contains("Notification")
        );
        assert!(add_hooks(CODEX, &mut json::parse("[]").unwrap(), path).is_err());
    }
    #[test]
    fn fr_16_hooks_are_added_once_and_other_settings_are_kept() {
        let mut v = json::parse("{\"model\": \"x\", \"hooks\": {\"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"mine\"}]}]}}").unwrap();
        let script = Path::new("/home/u/.config/muster/claude-status.sh");
        assert_eq!(add_hooks(EVENTS, &mut v, script), Ok(true));
        let text = json::pretty(&v);
        assert!(text.contains("\"model\": \"x\"") && text.contains("\"command\": \"mine\""));
        for (event, state) in EVENTS {
            assert!(text.contains(&format!("\"{event}\"")));
            assert_eq!(
                text.matches(&format!("claude-status.sh' {state}\""))
                    .count(),
                EVENTS.iter().filter(|(_, s)| s == state).count()
            );
        }
        assert_eq!(add_hooks(EVENTS, &mut v, script), Ok(false));
        assert_eq!(json::pretty(&v), text);
    }

    #[test]
    fn fr_13_only_requests_for_input_mark_a_session_blocked() {
        let types: Vec<_> = INPUT_NOTIFICATIONS.split('|').collect();
        for kind in ["idle_prompt", "auth_success", "agent_completed"] {
            assert!(!types.contains(&kind));
        }
        for kind in [
            "permission_prompt",
            "agent_needs_input",
            "elicitation_dialog",
            "elicitation_url_dialog",
        ] {
            assert!(types.contains(&kind));
        }
    }

    #[test]
    fn fr_16_unexpected_shapes_are_refused() {
        let script = Path::new("/s");
        for bad in ["[]", "{\"hooks\": 1}", "{\"hooks\": {\"Stop\": {}}}"] {
            assert!(
                add_hooks(EVENTS, &mut json::parse(bad).unwrap(), script).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn fr_16_diff_marks_added_and_removed_lines() {
        assert_eq!(
            diff("a\nb\nc\n", "a\nx\nc\nd\n"),
            "  a\n+ x\n- b\n  c\n+ d\n"
        );
        assert_eq!(diff("", "a\n"), "+ a\n");
    }
}
