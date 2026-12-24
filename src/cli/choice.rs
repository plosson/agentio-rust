use super::*;
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};
use std::io::{self, IsTerminal, Read};

struct Restore(Termios);
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = tcsetattr(io::stdin(), OptionalActions::Now, &self.0);
    }
}

/// A single-choice setup prompt. Never consume a piped response meant for a
/// different step. The terminal is restored before returning or exiting.
pub fn select(label: &str, choices: &[String]) -> Result<usize> {
    if !io::stdin().is_terminal() {
        return Err(invalid(
            "Interactive input required but not running in terminal\nSuggestion: Run this command in an interactive terminal",
        ));
    }
    if choices.is_empty() {
        return Err(invalid("No choices available"));
    }
    let mut input = io::stdin().lock();
    let original = tcgetattr(&input).map_err(io::Error::from)?;
    let mut raw = original.clone();
    raw.make_raw();
    tcsetattr(&input, OptionalActions::Now, &raw).map_err(io::Error::from)?;
    let restore = Restore(original);
    let mut index = 0;
    let mut digits = String::new();
    let clean = |s: &str| s.chars().filter(|ch| !ch.is_control()).collect::<String>();
    eprint!("? {} (↑/↓ or number, Enter to select)\r\n", clean(label));
    for (i, c) in choices.iter().enumerate() {
        eprint!("  {}. {}\r\n", i + 1, clean(c));
    }
    let mut escaped = 0;
    loop {
        eprint!("\r\x1b[2K❯ {}. {}", index + 1, clean(&choices[index]));
        let mut byte = [0];
        input.read_exact(&mut byte)?;
        match byte[0] {
            3 | 4 => {
                drop(restore);
                eprintln!();
                std::process::exit(130);
            }
            b'\r' | b'\n' => {
                drop(restore);
                eprintln!();
                return Ok(index);
            }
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
