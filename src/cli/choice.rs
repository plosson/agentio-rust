use super::editor::{Key, Line};
use super::*;
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};
use std::io::{self, BufRead, IsTerminal};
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
        let kind = if multiple { "checkbox" } else { "select" };
        return Err(Error(
            "UNKNOWN_ERROR",
            format!("[{kind} prompt] No selectable choices. All choices are disabled."),
        ));
    }
    let mut input = io::stdin().lock();
    let restore = raw_input()?;
    let mut index = initial.min(choices.len() - 1);
    let mut search = Line::default();
    let mut last_key = Instant::now();
    let clean = |s: &str| s.chars().filter(|ch| !ch.is_control()).collect::<String>();
    let names = choices.iter().map(|name| clean(name)).collect::<Vec<_>>();
    let mut checked = vec![checked_default.unwrap_or_default(); choices.len()];
    let prefixes = names
        .iter()
        .map(|name| name.to_lowercase())
        .collect::<Vec<_>>();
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
        let chunk = input.fill_buf()?;
        let Some(&first) = chunk.first() else {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        };
        // Inquirer's readline consumes the whole paste when submitting.
        // A Ctrl+C in that chunk still cancels the pending selection.
        let byte = if matches!(first, b'\r' | b'\n') {
            let len = chunk.len();
            let interrupted = chunk.contains(&3);
            input.consume(len);
            if interrupted { 3 } else { first }
        } else {
            input.consume(1);
            first
        };
        if !multiple && last_key.elapsed() >= Duration::from_millis(700) {
            search.clear();
        }
        match byte {
            3 => {
                drop(restore);
                eprintln!();
                return Err(Error(
                    "UNKNOWN_ERROR",
                    "User force closed the prompt with SIGINT".into(),
                ));
            }
            4 if search.text().is_empty() => {
                // Ctrl+D closes an empty readline prompt without committing
                // the highlighted option. With text it acts as Delete.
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
            _ => {}
        }
        let Some(key) = search.key(byte, &mut input)? else {
            continue;
        };
        last_key = Instant::now();
        match key {
            // rxvt uses lowercase CSI and SS3 suffixes for modified arrows.
            Key::Sequence(direction @ (b'A' | b'B' | b'a' | b'b')) => {
                if !multiple {
                    search.clear();
                }
                index = if direction.eq_ignore_ascii_case(&b'A') {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(choices.len() - 1)
                };
            }
            Key::Plain(b' ') | Key::Meta(b' ') if multiple => {
                checked[index] = !checked[index];
                changed = true;
            }
            Key::Plain(b'a' | b'A' | 1) | Key::Meta(b'a' | b'A') if multiple => {
                let all = checked.iter().all(|v| *v);
                checked.fill(!all);
                changed = true;
            }
            Key::Plain(b'i' | b'I') | Key::Meta(b'i' | b'I') if multiple => {
                checked.iter_mut().for_each(|v| *v = !*v);
                changed = true;
            }
            Key::Plain(n @ b'1'..=b'9') | Key::Meta(n @ b'1'..=b'9') if multiple => {
                let position = (n - b'1') as usize;
                if position < choices.len() {
                    index = position;
                    checked[index] = !checked[index];
                    changed = true;
                }
            }
            Key::Plain(8 | 127) | Key::Meta(8 | 127) if !multiple => search.clear(),
            _ if !multiple => {
                let prefix = search.text().to_lowercase();
                if matches!(key, Key::Plain(b'0'..=b'9'))
                    && let Some(n) = choice_number(&prefix)
                {
                    if n.fract() == 0. && n >= 1. && n <= choices.len() as f64 {
                        index = n as usize - 1;
                    }
                } else if let Some(position) =
                    prefixes.iter().position(|name| name.starts_with(&prefix))
                {
                    index = position;
                }
            }
            _ => {}
        }
    }
}

// Inquirer uses Number(line) on digit keys. The search is already lowercase.
fn choice_number(prefix: &str) -> Option<f64> {
    let value = prefix.trim_matches(js_space);
    for (marker, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = value.strip_prefix(marker) {
            if digits.starts_with('+') {
                return None;
            }
            return u64::from_str_radix(digits, radix).ok().map(|n| n as f64);
        }
    }
    value.parse().ok()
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
