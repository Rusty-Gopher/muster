//! One-shot local views. No repository commands run while handling keys.
use super::*;

fn byte() -> Result<u8, String> {
    let mut b = [0];
    match rustix::io::read(stdin(), &mut b) {
        Ok(1) => Ok(b[0]),
        _ => Err("terminal input ended".into()),
    }
}

fn key() -> Result<u8, String> {
    let b = byte()?;
    if b != 27 || !wait_readable(Duration::from_millis(40)) {
        return Ok(b);
    }
    if !matches!(byte()?, b'[' | b'O') {
        return Ok(0);
    }
    let mut seq = Vec::new();
    while seq.len() < 16 && wait_readable(Duration::from_millis(40)) {
        let b = byte()?;
        seq.push(b);
        if (64..=126).contains(&b) {
            break;
        }
    }
    Ok(match seq.as_slice() {
        b"A" => b'k',
        b"B" => b'j',
        b"C" => b'l',
        b"D" => b'h',
        b"5~" => b'b',
        b"6~" => b' ',
        b"200~" => {
            let mut end = [0; 6];
            while &end != b"\x1b[201~" {
                end.rotate_left(1);
                end[5] = byte()?;
            }
            0
        }
        _ => 0,
    })
}

fn safe(row: &str) -> String {
    let mut text = String::new();
    for c in row.chars() {
        match c {
            '\t' => text.push_str("    "),
            c if c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') => {
                text.extend(c.escape_default())
            }
            c => text.push(c),
        }
    }
    text
}

/// Enter returns a worktree index only. A review has no executable actions.
pub fn browse(rows: &[&str], review: bool) -> Result<Option<usize>, String> {
    let title = if review { "Review" } else { "Worktrees" };
    table(rows, title, !review, review)
}

/// ssh reads its settings through this process, which must be open to it between views.
struct Soften;

impl Drop for Soften {
    fn drop(&mut self) {
        use rustix::process::{DumpableBehavior, set_dumpable_behavior};
        let _ = set_dumpable_behavior(DumpableBehavior::Dumpable);
    }
}

/// Every word of the filter appears in the row.
fn holds(row: &str, filter: &str) -> bool {
    let row = row.to_lowercase();
    filter
        .to_lowercase()
        .split_whitespace()
        .all(|word| row.contains(word))
}

/// The title and rows are display data. Selection only returns an index.
pub fn table(
    rows: &[&str],
    title: &str,
    select: bool,
    review: bool,
) -> Result<Option<usize>, String> {
    if rows.is_empty() {
        return Err("No entries".into());
    }
    if !isatty(stdin()) || !isatty(stdout()) {
        return Err("Interactive view needs a terminal".into());
    }
    harden().map_err(|e| e.to_string())?;
    let _soften = Soften;
    let saved = tcgetattr(stdin()).map_err(|e| e.to_string())?;
    let mut raw = saved.clone();
    raw.make_raw();
    *SAVED.lock().unwrap_or_else(|e| e.into_inner()) = Some(saved);
    let _guard = Guard;
    tcsetattr(stdin(), OptionalActions::Flush, &raw).map_err(|e| e.to_string())?;
    let mut out = std::io::stdout().lock();
    ENTERED.store(true, Ordering::SeqCst);
    out.write_all(ENTER).map_err(|e| e.to_string())?;
    let all = rows;
    let (mut sel, mut left) = (0usize, 0usize);
    let (mut filter, mut typing) = (String::new(), false);
    loop {
        let index: Vec<usize> = (0..all.len()).filter(|&i| holds(all[i], &filter)).collect();
        let none = ["No matches"];
        let rows: Vec<&str> = if index.is_empty() {
            none.to_vec()
        } else {
            index.iter().map(|&i| all[i]).collect()
        };
        sel = sel.min(rows.len() - 1);
        let (w, h) = size().ok_or("cannot read size")?;
        if w < 12 || h < 3 {
            return Err("Need at least 12 columns and 3 rows".into());
        }
        let page = usize::from(h) - 2;
        let width = usize::from(w) - 1;
        let start = sel
            .saturating_sub(page / 2)
            .min(rows.len().saturating_sub(page));
        let title: String = safe(title).chars().take(width.saturating_sub(12)).collect();
        let help = if !select && !review {
            "q back  j/k line  h/l pan  Space/b page"
        } else if review {
            "q quit  n/N hunk  j/k line  h/l pan  Space/b page"
        } else {
            "Enter open  / filter  q cancel  j/k select  h/l pan"
        };
        let typed = format!("/{}", safe(&filter));
        let help = if typing || !filter.is_empty() {
            typed.as_str()
        } else {
            help
        };
        let mut frame = format!(
            "\x1b[?25l\x1b[H\x1b[2J\x1b[1m{title}  {}/{}\x1b[0m",
            sel + 1,
            rows.len()
        );
        for (i, row) in rows.iter().enumerate().skip(start).take(page) {
            let style = if sel == i {
                "7"
            } else if review && row.starts_with('+') {
                "32"
            } else if review && row.starts_with('-') {
                "31"
            } else if review && row.starts_with("@@") {
                "36"
            } else {
                "0"
            };
            let visible: String = safe(row).chars().skip(left).take(width).collect();
            frame.push_str(&format!(
                "\x1b[{};1H\x1b[{style}m{visible}\x1b[0m",
                i - start + 2
            ));
        }
        frame.push_str(&format!(
            "\x1b[{h};1H{}",
            help.chars().take(width).collect::<String>()
        ));
        out.write_all(frame.as_bytes())
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())?;
        let old = sel;
        if typing {
            match byte()? {
                b'\r' => typing = false,
                27 | 3 => {
                    while wait_readable(Duration::from_millis(40)) {
                        byte()?;
                    }
                    (typing, filter) = (false, String::new());
                }
                8 | 127 => {
                    filter.pop();
                }
                b if (32..127).contains(&b) && filter.len() < 64 => filter.push(b as char),
                _ => {}
            }
            sel = 0;
            continue;
        }
        match key()? {
            b'/' if select => typing = true,
            b'q' | 3 | 27 => return Ok(None),
            b'\r' if select => {
                if let Some(&i) = index.get(sel) {
                    return Ok(Some(i));
                }
            }
            b'j' => sel += 1,
            b'k' => sel = sel.saturating_sub(1),
            b'g' => sel = 0,
            b'G' => sel = rows.len() - 1,
            b' ' => sel += page,
            b'b' => sel = sel.saturating_sub(page),
            b'l' => {
                left = (left + width / 2).min(safe(rows[sel]).chars().count().saturating_sub(width))
            }
            b'h' => left = left.saturating_sub(width / 2),
            b'n' if review => {
                sel = (sel + 1..rows.len())
                    .find(|&i| rows[i].starts_with("@@"))
                    .unwrap_or(sel)
            }
            b'N' if review => {
                sel = (0..sel)
                    .rev()
                    .find(|&i| rows[i].starts_with("@@"))
                    .unwrap_or(sel)
            }
            _ => {}
        }
        sel = sel.min(rows.len() - 1);
        if sel != old {
            left = 0;
        }
    }
}

#[test]
fn view_escapes_control_and_direction_overrides() {
    assert_eq!(safe("ab\tcd"), "ab    cd");
    let rendered = safe("x\x1b]52;evil\x07\u{202e}");
    assert!(!rendered.contains(char::is_control) && !rendered.contains('\u{202e}'));
}
