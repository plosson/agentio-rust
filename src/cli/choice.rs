use super::*;
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};
use std::io::{self, IsTerminal, Read};
use std::time::{Duration, Instant};

pub(super) struct Restore(Termios);
pub(super) fn raw_input() -> Result<Restore> {
    let input = io::stdin();
    let original = tcgetattr(&input).map_err(io::Error::from)?;
    let mut raw = original.clone();
    raw.make_raw();
    tcsetattr(&input, OptionalActions::Now, &raw).map_err(io::Error::from)?;
    Ok(Restore(original))
}
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.0);
    }
}

/// A single-choice setup prompt. Never consume a piped response meant for a
/// different step. The terminal is restored before returning or exiting.
pub fn select(label: &str, choices: &[String]) -> Result<usize> {
    select_default(label, choices, 0)
}

pub fn select_default(label: &str, choices: &[String], initial: usize) -> Result<usize> {
    Ok(choose(label, choices, None, initial)?[0])
}

pub fn checkbox(label: &str, choices: &[String], initially_checked: bool) -> Result<Vec<usize>> {
    choose(label, choices, Some(initially_checked), 0)
}

fn choose(
    label: &str,
    choices: &[String],
    checked_default: Option<bool>,
    initial: usize,
) -> Result<Vec<usize>> {
    let multiple = checked_default.is_some();
    if !io::stdin().is_terminal() {
        return Err(invalid(
            "Interactive input required but not running in terminal\nSuggestion: Run this command in an interactive terminal",
        ));
    }
    if choices.is_empty() {
        return Err(invalid("No choices available"));
    }
    let mut input = io::stdin().lock();
    let restore = raw_input()?;
    let mut index = initial.min(choices.len() - 1);
    let mut search = Vec::new();
    let mut last_key = Instant::now();
    let clean = |s: &str| s.chars().filter(|ch| !ch.is_control()).collect::<String>();
    let names = choices.iter().map(|name| clean(name)).collect::<Vec<_>>();
    let mut checked = vec![checked_default.unwrap_or_default(); choices.len()];
    let mut escaped = 0;
    let hint = if multiple {
        "Space or number to toggle, a for all, i to invert"
    } else {
        "type to search or enter a number"
    };
    eprint!("? {} (↑/↓, {hint}, Enter to select)\r\n", clean(label));
    let mut previous = None;
    let mut changed = true;
    loop {
        if changed || previous != Some(index) {
            render(
                &names,
                index,
                multiple.then_some(&checked),
                previous.is_some(),
            );
            previous = Some(index);
            changed = false;
        }
        let mut byte = [0];
        input.read_exact(&mut byte)?;
        match byte[0] {
            3 => {
                drop(restore);
                eprintln!();
                return Err(Error(
                    "UNKNOWN_ERROR",
                    "User force closed the prompt with SIGINT".into(),
                ));
            }
            4 => {
                // Ctrl+D closes an empty readline prompt without committing
                // the highlighted option. With text it acts as Delete.
                if !search.is_empty() && last_key.elapsed() < Duration::from_millis(700) {
                    continue;
                }
                drop(restore);
                eprintln!();
                std::process::exit(0);
            }
            b'\r' | b'\n' => {
                let selected = if multiple {
                    checked
                        .iter()
                        .enumerate()
                        .filter_map(|(i, v)| v.then_some(i))
                        .collect()
                } else {
                    vec![index]
                };
                if selected.is_empty() {
                    drop(restore);
                    eprintln!();
                    return Err(invalid("At least one option must be selected"));
                }
                drop(restore);
                eprintln!();
                return Ok(selected);
            }
            b' ' if multiple && escaped == 0 => {
                checked[index] = !checked[index];
                changed = true;
            }
            b'a' | b'A' if multiple && escaped == 0 => {
                let all = checked.iter().all(|v| *v);
                checked.fill(!all);
                changed = true;
            }
            b'i' | b'I' if multiple && escaped == 0 => {
                checked.iter_mut().for_each(|v| *v = !*v);
                changed = true;
            }
            27 => {
                escaped = 1;
                continue;
            }
            b'[' | b'O' if escaped == 1 => {
                escaped = 2;
                continue;
            }
            // Modified arrows include numeric parameters such as 1;5.
            // Consume them as part of the key, never as checkbox shortcuts.
            0x20..=0x3f if escaped == 2 => continue,
            b'A' if escaped == 2 => index = index.saturating_sub(1),
            b'B' if escaped == 2 => index = (index + 1).min(choices.len() - 1),
            n @ b'1'..=b'9' if multiple && escaped == 0 => {
                let position = (n - b'1') as usize;
                if position < choices.len() {
                    index = position;
                    changed = true;
                    checked[index] = !checked[index];
                }
            }
            n if !multiple && escaped == 0 && n >= 32 && n != 127 => {
                if last_key.elapsed() >= Duration::from_millis(700) {
                    search.clear();
                }
                last_key = Instant::now();
                search.push(n);
                if let Ok(prefix) = std::str::from_utf8(&search) {
                    let prefix = prefix.to_lowercase();
                    let found = if prefix.bytes().all(|b| b.is_ascii_digit()) {
                        prefix
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| n.checked_sub(1))
                            .filter(|n| *n < choices.len())
                    } else {
                        names
                            .iter()
                            .position(|name| name.to_lowercase().starts_with(&prefix))
                    };
                    if let Some(position) = found {
                        index = position
                    }
                }
                continue;
            }
            _ => (),
        }
        search.clear();
        escaped = 0;
    }
}

/// Keep the current selection and its neighbors visible, even in a long list.
fn render(names: &[String], index: usize, checked: Option<&[bool]>, redraw: bool) {
    let tty = io::stderr().is_terminal();
    let visible = names.len().min(7);
    let start = index.saturating_sub(visible / 2).min(names.len() - visible);
    let mut frame = String::new();
    if redraw {
        if tty {
            frame.push_str(&format!("\r\x1b[{visible}A"));
        } else {
            frame.push_str("\r\n");
        }
    }
    let clear = if tty { "\x1b[2K" } else { "" };
    for i in start..start + visible {
        let focus = if i == index { "❯" } else { " " };
        let marker = match checked {
            None => "",
            Some(c) if c[i] => "[x] ",
            Some(_) => "[ ] ",
        };
        frame.push_str(&format!(
            "{clear}{focus} {marker}{}. {}\r\n",
            i + 1,
            names[i]
        ));
    }
    frame.push_str(&format!("{clear}  {}/{}", index + 1, names.len()));
    if let Some(checked) = checked {
        frame.push_str(&format!(
            " ({} selected)",
            checked.iter().filter(|v| **v).count()
        ));
    }
    eprint!("{frame}");
}
