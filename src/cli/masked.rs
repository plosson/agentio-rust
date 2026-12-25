//! Setup secrets use the caller's terminal, including when a plugin asks
//! through the SDK socket. The secrets command uses the same editor with
//! all feedback disabled so even the length stays hidden.
use super::*;
use std::io::{self, IsTerminal, Read, Write};
use zeroize::Zeroizing;

#[derive(Default)]
struct Line {
    value: Zeroizing<String>,
    cursor: usize,
}

impl Line {
    fn left(&mut self) {
        if let Some((pos, _)) = self.value[..self.cursor].char_indices().next_back() {
            self.cursor = pos;
        }
    }
    fn right(&mut self) {
        if let Some(c) = self.value[self.cursor..].chars().next() {
            self.cursor += c.len_utf8();
        }
    }
    fn delete(&mut self) {
        if self.cursor < self.value.len() {
            self.value.remove(self.cursor);
        }
    }
    fn escape(&mut self, key: &[u8]) {
        match key {
            b"C" => self.right(),
            b"D" => self.left(),
            b"H" | b"1~" => self.cursor = 0,
            b"F" | b"4~" => self.cursor = self.value.len(),
            b"3~" => self.delete(),
            _ => (),
        }
    }
    fn edit(&mut self, byte: u8, input: &mut impl Read) -> Result<()> {
        match byte {
            1 => self.cursor = 0,
            5 => self.cursor = self.value.len(),
            2 => self.left(),
            6 => self.right(),
            8 | 127 if self.cursor > 0 => {
                self.left();
                self.delete();
            }
            4 => self.delete(),
            11 => self.value.truncate(self.cursor),
            21 => {
                self.value.drain(..self.cursor);
                self.cursor = 0;
            }
            23 => {
                let left = &self.value[..self.cursor];
                let start = left.trim_end().rfind(js_space).map_or(0, |pos| {
                    pos + left[pos..].chars().next().unwrap().len_utf8()
                });
                self.value.drain(start..self.cursor);
                self.cursor = start;
            }
            32..=126 | 194..=244 => {
                let len = match byte {
                    0..=127 => 1,
                    194..=223 => 2,
                    224..=239 => 3,
                    _ => 4,
                };
                let mut bytes = Zeroizing::new([0u8; 4]);
                bytes[0] = byte;
                input.read_exact(&mut bytes[1..len])?;
                let s = std::str::from_utf8(&bytes[..len])
                    .map_err(|_| invalid("Invalid UTF-8 input"))?;
                self.value.insert_str(self.cursor, s);
                self.cursor += len;
            }
            _ => (),
        }
        Ok(())
    }
}

pub(super) fn read(label: &str) -> Result<String> {
    edit_line(label, true)?.ok_or_else(|| {
        Error(
            "UNKNOWN_ERROR",
            "User force closed the prompt with SIGINT".into(),
        )
    })
}

pub(crate) fn prompt_hidden(label: &str) -> Result<String> {
    // Exit only after the terminal and the input buffer have been restored
    // and cleared by the editor's drop guards.
    match edit_line(label, false)? {
        Some(answer) => Ok(answer),
        None => std::process::exit(130),
    }
}

fn edit_line(label: &str, mask: bool) -> Result<Option<String>> {
    let mut input = io::stdin().lock();
    let mut output = io::stderr().lock();
    let _restore = super::choice::raw_input()?;
    let mut line = Line::default();
    write!(output, "{label}")?;
    let tty = mask && output.is_terminal();
    let mut masked = 0;
    let mut position = 0;
    let mut escape = Vec::new();
    loop {
        output.flush()?;
        let mut byte = [0];
        input.read_exact(&mut byte)?;
        // An incomplete escape sequence must never swallow Enter or Ctrl+C.
        let escaped = !escape.is_empty();
        match byte[0] {
            b'\n' | b'\r' => {
                write!(output, "\r\n")?;
                return Ok(Some(std::mem::take(&mut *line.value)));
            }
            3 => {
                write!(output, "\r\n")?;
                return Ok(None);
            }
            4 if line.value.is_empty() => {
                write!(output, "\r\n")?;
                if !mask {
                    return Ok(Some(String::new()));
                }
                return Err(invalid("Input cancelled"));
            }
            27 => {
                escape.clear();
                escape.push(27);
                continue;
            }
            b if escaped => {
                if escape.len() == 1 {
                    if matches!(b, b'[' | b'O') {
                        escape.push(b)
                    } else {
                        escape.clear()
                    }
                    continue;
                }
                escape.push(b);
                if (0x40..=0x7e).contains(&b) {
                    line.escape(&escape[2..]);
                    escape.clear();
                } else if escape.len() < 16 {
                    continue;
                } else {
                    escape.clear()
                }
            }
            b => line.edit(b, &mut input)?,
        }
        if !tty {
            continue;
        }
        // Long pasted tokens are generally ASCII. Keep that path linear.
        let (width, cursor) = if !escaped && matches!(byte[0],32..=126 | 194..=244) {
            let added = if byte[0] >= 240 { 2 } else { 1 };
            (masked + added, position + added)
        } else {
            (
                line.value.encode_utf16().count(),
                line.value[..line.cursor].encode_utf16().count(),
            )
        };
        if width != masked {
            if position < masked {
                write!(output, "\x1b[{}C", masked - position)?
            }
            if width > masked {
                write!(output, "{}", "*".repeat(width - masked))?
            } else {
                write!(output, "\x1b[{}D\x1b[K", masked - width)?
            }
            position = width;
            masked = width;
        }
        if cursor != position {
            write!(
                output,
                "\x1b[{}{}",
                cursor.abs_diff(position),
                if cursor < position { "D" } else { "C" }
            )?;
            position = cursor;
        }
    }
}
