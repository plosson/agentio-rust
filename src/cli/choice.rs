use super::*;
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};
use std::io::{self, IsTerminal, Read};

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
    let mut digits = String::new();
    let clean = |s: &str| s.chars().filter(|ch| !ch.is_control()).collect::<String>();
    eprint!("? {} (↑/↓ or number, Enter to select)\r\n", clean(label));
    for (i, c) in choices.iter().enumerate() {
        eprint!("  {}. {}\r\n", i + 1, clean(c));
    }
    let mut checked = vec![checked_default.unwrap_or_default(); choices.len()];
    if multiple {
        eprint!("  Space toggles a choice, a toggles all, i inverts the selection\r\n");
    }
    let mut escaped = 0;
    loop {
        let marker = if !multiple {
            ""
        } else if checked[index] {
            "[x] "
        } else {
            "[ ] "
        };
        eprint!(
            "\r\x1b[2K❯ {marker}{}. {}",
            index + 1,
            clean(&choices[index])
        );
        if multiple {
            eprint!(" ({} selected)", checked.iter().filter(|v| **v).count());
        }
        let mut byte = [0];
        input.read_exact(&mut byte)?;
        match byte[0] {
            3 | 4 => {
                drop(restore);
                eprintln!();
                std::process::exit(130);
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
                    eprint!("\r\nSelect at least one profile.\r\n");
                    continue;
                }
                drop(restore);
                eprintln!();
                return Ok(selected);
            }
            b' ' if multiple => checked[index] = !checked[index],
            b'a' if multiple => {
                let all = checked.iter().all(|v| *v);
                checked.fill(!all);
            }
            b'i' if multiple => checked.iter_mut().for_each(|v| *v = !*v),
            27 => {
                escaped = 1;
                continue;
            }
            b'[' | b'O' if escaped == 1 => {
                escaped = 2;
                continue;
            }
            b'A' if escaped == 2 => index = index.saturating_sub(1),
            b'B' if escaped == 2 => index = (index + 1).min(choices.len() - 1),
            n @ b'0'..=b'9' if escaped == 0 => {
                digits.push(n as char);
                if let Ok(i @ 1..) = digits.parse::<usize>()
                    && i <= choices.len()
                {
                    index = i - 1;
                    continue;
                }
            }
            _ => (),
        }
        digits.clear();
        escaped = 0;
    }
}
