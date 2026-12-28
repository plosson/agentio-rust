//! Single-line terminal input for native commands and SDK questions.
//! Keep visible, masked and completely hidden feedback separate.
mod history;
use super::*;
use std::io::{self, BufRead, IsTerminal, Write};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;
use unicode_width::UnicodeWidthStr;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq)]
enum Feedback {
    Visible,
    Confirm,
    Masked,
    PipedMask,
    Hidden,
}

pub(super) enum Key {
    Plain(u8),
    Meta(u8),
    Up,
    Down,
    Sequence,
}

#[derive(Default)]
pub(super) struct Line {
    history: history::History,
    sequence: Vec<u8>,
    escape_started: Option<Instant>,
    value: Zeroizing<String>,
    cursor: usize,
    // Readline's kill ring belongs to just this question. Never carry a
    // password over into a later visible prompt.
    cuts: Vec<Zeroizing<String>>,
    current: usize,
    pasted: bool,
}

impl Line {
    pub(super) fn text(&self) -> &str {
        &self.value
    }
    // Restoring the insertion point after submission would start the next
    // prompt inside a wrapped answer. Let the terminal calculate the rows
    // for wide characters, tabs and combining marks as it redraws the text.
    fn redraw_visible(&self, out: &mut impl Write, submitted: bool) -> io::Result<()> {
        write!(out, "\x1b[u\x1b[J{}", self.text())?;
        if !submitted && self.cursor != self.value.len() {
            write!(out, "\x1b[u{}", &self.value[..self.cursor])?;
        }
        Ok(())
    }

    pub(super) fn clear(&mut self) {
        self.history = history::History::default();
        self.value.clear();
        self.cursor = 0;
        self.pasted = false;
    }

    // Inquirer clears readline and writes the completed or rejected answer
    // back in one operation. Undo returns to an empty line. Record only the
    // insertion length so a masked retry needs no extra plaintext copy.
    fn restart_edit(&mut self) {
        self.history = history::History::default();
        self.cursor = self.value.len();
        self.pasted = false;
        self.sequence.clear();
        if self.cursor != 0 {
            self.history.record("", 0, 0..0, self.cursor);
        }
    }

    // Readline waits 500 ms for a Meta key after a standalone Escape.
    // Once CSI or SS3 has started, keep waiting for the whole sequence.
    pub(super) fn expire_escape(&mut self) {
        if self.sequence == [27]
            && self
                .escape_started
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(500))
        {
            self.sequence.clear();
        }
    }

    // Decode an entire key before interpreting a shortcut. Numeric CSI
    // parameters and UTF-8 continuation bytes are never separate choices.
    pub(super) fn key(&mut self, byte: u8, input: &mut impl BufRead) -> Result<Option<Key>> {
        if byte == 27 {
            self.escape_started = Some(Instant::now());
            self.sequence.clear();
            self.sequence.push(byte);
            return Ok(None);
        }
        if self.sequence.is_empty() {
            self.edit(byte, input)?;
            return Ok(Some(Key::Plain(byte)));
        }
        if self.sequence.len() == 1 {
            if matches!(byte, b'[' | b'O') {
                self.sequence.push(byte);
                return Ok(None);
            }
            self.sequence.clear();
            // Readline receives one decoded character for an Alt shortcut.
            // An unbound shortcut must not insert its continuation bytes.
            if !byte.is_ascii() {
                let mut bytes = Zeroizing::new([0u8; 4]);
                input_character(byte, input, &mut bytes)?;
            }
            self.meta(byte);
            return Ok(Some(Key::Meta(byte)));
        }
        self.sequence.push(byte);
        // Linux console F1–F5 use ESC [[ A through ESC [[ E. The
        // second '[' is a prefix, so its suffix must never become input.
        if self.sequence == b"\x1b[[" {
            return Ok(None);
        }
        // rxvt terminates shifted editing keys with '$'. Waiting for a
        // standard CSI final byte would consume the next typed character.
        let shifted = matches!(self.sequence.as_slice(), [27, b'[', params @ .., b'$']
            if !params.is_empty() && params.iter().all(|b| b.is_ascii_digit() || *b == b';'));
        if shifted || (0x40..=0x7e).contains(&byte) {
            let mut sequence = std::mem::take(&mut self.sequence);
            let event = self.escape(sequence[1], &sequence[2..]);
            sequence.clear();
            self.sequence = sequence;
            return Ok(Some(event));
        }
        if self.sequence.len() >= 16 {
            self.sequence.clear();
        }
        Ok(None)
    }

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
    fn erase(&mut self, range: std::ops::Range<usize>) {
        self.history
            .record(&self.value, self.cursor, range.clone(), 0);
        self.cursor = range.start;
        self.value.drain(range);
    }
    fn delete(&mut self) {
        if let Some(c) = self.value[self.cursor..].chars().next() {
            self.erase(self.cursor..self.cursor + c.len_utf8());
        }
    }
    // Readline groups ASCII word characters separately from punctuation
    // and non-ASCII text. Both directions include the spaces after a run.
    fn word(c: char) -> bool {
        c.is_ascii_alphanumeric() || c == '_'
    }
    fn previous_word(&self) -> usize {
        let left = self.value[..self.cursor].trim_end_matches(js_space);
        let Some(last) = left.chars().next_back() else {
            return 0;
        };
        left.trim_end_matches(|c| !js_space(c) && Self::word(c) == Self::word(last))
            .len()
    }
    fn next_word(&self) -> usize {
        let right = &self.value[self.cursor..];
        let Some(first) = right.chars().next() else {
            return self.cursor;
        };
        let rest = right.trim_start_matches(|c| !js_space(c) && Self::word(c) == Self::word(first));
        self.value.len() - rest.trim_start_matches(js_space).len()
    }
    fn erase_previous(&mut self) {
        let start = self.previous_word();
        if start != self.cursor {
            self.erase(start..self.cursor);
        }
    }
    fn erase_next(&mut self) {
        // Unlike word navigation, forward deletion starting on punctuation
        // consumes all non-word characters, including intervening spaces.
        let right = &self.value[self.cursor..];
        let end = if right.starts_with(|c| !js_space(c) && !Self::word(c)) {
            self.value.len() - right.trim_start_matches(|c| !Self::word(c)).len()
        } else {
            self.next_word()
        };
        if end != self.cursor {
            self.erase(self.cursor..end);
        }
    }
    fn cut(&mut self, range: std::ops::Range<usize>) {
        if range.is_empty() {
            self.erase(range);
            return;
        }
        let text = &self.value[range.clone()];
        if self.cuts.first().is_none_or(|s| s.as_str() != text) {
            self.cuts.insert(0, Zeroizing::new(text.to_owned()));
            self.cuts.truncate(32);
        }
        self.current = 0;
        self.erase(range);
    }
    fn paste(&mut self, cycle: bool) {
        if self.cuts.is_empty() || (cycle && !self.pasted) {
            return;
        }
        if cycle {
            let start = self.cursor - self.cuts[self.current].len();
            self.history.replace_paste();
            self.value.drain(start..self.cursor);
            self.cursor = start;
            self.current = (self.current + 1) % self.cuts.len();
        }
        let text = &self.cuts[self.current];
        self.history.record(
            &self.value,
            self.cursor,
            self.cursor..self.cursor,
            text.len(),
        );
        self.value.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.pasted = true;
    }
    fn meta(&mut self, key: u8) {
        let key = key.to_ascii_lowercase();
        if key == b'y' {
            self.paste(true);
            return;
        }
        self.pasted = false;
        match key {
            b'b' => self.cursor = self.previous_word(),
            b'f' => self.cursor = self.next_word(),
            b'd' => self.erase_next(),
            8 | 127 => self.erase_previous(),
            _ => (),
        }
    }
    fn escape(&mut self, prefix: u8, key: &[u8]) -> Key {
        self.pasted = false;
        // Xterm encodes Shift, Alt, Ctrl and Meta as a bit mask plus one.
        // Readline also accepts short forms such as ESC [ 5 D.
        let (key, modifier) = match key {
            // Function keys can also end in A or B. Only recognized
            // CSI and SS3 arrow sequences should move the menu cursor.
            [k @ (b'A' | b'B' | b'a' | b'b')]
            | [b'0'..=b'9', k @ (b'A' | b'B' | b'a' | b'b')] => (*k, 0),
            [b'0'..=b'9', b';', b'0'..=b'9', k @ (b'A' | b'B' | b'a' | b'b')]
                if prefix == b'[' => (*k, 0),
            // CSI accepts any single digit before the modifier. Readline
            // ignores this parameter, even when it isn't the usual 1.
            [b'0'..=b'9', b';', m @ b'1'..=b'9', k @ (b'C' | b'D' | b'H' | b'F' | b'c' | b'd')]
                if prefix == b'[' => (*k, *m - b'1'),
            [m @ b'1'..=b'9', k @ (b'C' | b'D' | b'H' | b'F' | b'c' | b'd')] => (*k, *m - b'1'),
            // rxvt's $ and ^ add Shift and Ctrl to the explicit modifier.
            [b'3', b';', m @ b'0'..=b'9', suffix @ (b'~' | b'$' | b'^')] => {
                let implied = match suffix {
                    b'$' => 1,
                    b'^' => 4,
                    _ => 0,
                };
                let explicit = if *m == b'0' { 7 } else { *m - b'1' };
                (b'~', explicit | implied)
            }
            [c @ (b'c' | b'd')] => (*c, 0),
            [b'1' | b'7', b';', m @ (b'1' | b'2'), b'~'] => (b'H', *m - b'1'),
            [b'4' | b'8', b';', m @ (b'1' | b'2'), b'~'] => (b'F', *m - b'1'),
            b"7$" | [b'7', b';', b'1' | b'2', b'$'] => (b'H', 1),
            b"8$" | [b'8', b';', b'1' | b'2', b'$'] => (b'F', 1),
            b"3$" => (b'~', 1),
            b"3^" => (b'~', 4),
            b"3~" => (b'~', 0),
            b"H" | b"1~" | b"7~" => (b'H', 0),
            b"F" | b"4~" | b"8~" => (b'F', 0),
            b"C" => (b'C', 0),
            b"D" => (b'D', 0),
            _ => return Key::Sequence,
        };
        // rxvt lowercase arrows add Shift in CSI and Ctrl in SS3.
        // Keep explicit modifiers so Ctrl+Shift does not move by word.
        let (key, modifier) = if matches!(key, b'c' | b'd') {
            let implied = if prefix == b'O' { 4 } else { 1 };
            (key.to_ascii_uppercase(), modifier | implied)
        } else {
            (key, modifier)
        };
        match (key, modifier) {
            (b'A' | b'a', _) => return Key::Up,
            (b'B' | b'b', _) => return Key::Down,
            (b'C', 0 | 1) => self.right(),
            (b'D', 0 | 1) => self.left(),
            // Both Alt and Meta can accompany Ctrl in a word movement.
            (b'C', 4 | 6 | 12) => self.cursor = self.next_word(),
            (b'D', 4 | 6 | 12) => self.cursor = self.previous_word(),
            (b'H', 0 | 1) => self.cursor = 0,
            (b'F', 0 | 1) => self.cursor = self.value.len(),
            (b'~', 0 | 1) => self.delete(),
            (b'~', 5 | 7) => self.cut(self.cursor..self.value.len()),
            (b'~', _) => self.erase_next(),
            _ => (),
        }
        Key::Sequence
    }
    fn edit(&mut self, byte: u8, input: &mut impl BufRead) -> Result<()> {
        self.pasted = false;
        match byte {
            1 => self.cursor = 0,
            5 => self.cursor = self.value.len(),
            2 => self.left(),
            6 => self.right(),
            8 | 127 if self.cursor > 0 => {
                let start = self.value[..self.cursor]
                    .char_indices()
                    .next_back()
                    .unwrap()
                    .0;
                self.erase(start..self.cursor);
            }
            4 => self.delete(),
            11 => self.cut(self.cursor..self.value.len()),
            21 => self.cut(0..self.cursor),
            23 => self.erase_previous(),
            25 => self.paste(false),
            30 | 31 => self
                .history
                .restore(&mut self.value, &mut self.cursor, byte == 30),
            // Readline inserts ASCII file and group separators literally.
            // The adjacent record and unit separators are redo and undo.
            b'\t' | 28 | 29 | 32..=126 | 128..=255 => {
                let mut bytes = Zeroizing::new([0u8; 4]);
                let s = input_character(byte, input, &mut bytes)?;
                self.history
                    .record(&self.value, self.cursor, self.cursor..self.cursor, s.len());
                self.value.insert_str(self.cursor, s);
                self.cursor += s.len();
            }
            _ => (),
        }
        Ok(())
    }
}

/// Keep polling for a browser callback or window closure while editing. Never
/// block on the next key, even if a UTF-8 character spans two terminal reads.
pub(crate) struct PendingPrompt {
    restore: Option<super::choice::Restore>,
    prompt: String,
    hidden_label: Option<String>,
    line: Line,
    partial: Zeroizing<Vec<u8>>,
}

pub(crate) enum PromptEvent<'a> {
    Pending,
    Submitted(&'a str),
    Closed,
}

impl PendingPrompt {
    pub(crate) fn start(label: &str) -> Result<Option<Self>> {
        if !io::stderr().is_terminal() {
            eprint!("{label}");
            return Ok(None);
        }
        Self::open(label, None).map(Some)
    }

    pub(super) fn secret(label: &str) -> Result<Self> {
        Self::open(&format!("? {label}: "), Some(label.to_owned()))
    }

    fn open(prompt: &str, hidden_label: Option<String>) -> Result<Self> {
        // Readline edits piped input when stderr is a terminal. Only a
        // real input terminal needs raw mode or should echo a redirect.
        let restore = io::stdin()
            .is_terminal()
            .then(super::choice::raw_input)
            .transpose()?;
        eprint!("{prompt}");
        if hidden_label.is_none() && restore.is_some() {
            eprint!("\x1b[s");
        }
        Ok(Self {
            prompt: prompt.to_owned(),
            hidden_label,
            restore,
            line: Line::default(),
            partial: Zeroizing::new(Vec::new()),
        })
    }

    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<PromptEvent<'_>> {
        // The caller supplies at most one line. An interrupt must still
        // cancel if it arrives halfway through a multibyte character.
        if bytes.is_empty()
            || bytes.contains(&3)
            || (self.hidden_label.is_some() && bytes.contains(&4))
        {
            return Ok(PromptEvent::Closed);
        }
        self.line.expire_escape();
        self.partial.extend_from_slice(bytes);
        let mut input = self.partial.as_slice();
        let before = self.line.value.len();
        let mut append = self.line.cursor == before && self.line.sequence.is_empty();
        let mut clear = false;
        let mut submitted = false;
        while let Some((&byte, rest)) = input.split_first() {
            match byte {
                b'\r' | b'\n' => {
                    submitted = true;
                    break;
                }
                4 if self.line.value.is_empty() => {
                    return Ok(PromptEvent::Closed);
                }
                _ => {}
            }
            if self.line.sequence.len() <= 1
                && input.len() < key_len(byte)
                && std::str::from_utf8(input).is_err_and(|e| e.error_len().is_none())
            {
                break;
            }
            append &= matches!(byte, 32..=126 | 194..=244);
            clear |= byte == 12 && self.line.sequence.is_empty();
            input = rest;
            self.line.key(byte, &mut input)?;
            if self.line.value.len() > 64 * 1024 {
                return Err(invalid(match &self.hidden_label {
                    Some(label) => format!("{label} is too long"),
                    None => "Redirect URL too long".to_owned(),
                }));
            }
        }
        let consumed = self.partial.len() - input.len();
        self.partial.drain(..consumed);
        if self.hidden_label.is_none() && self.restore.is_some() {
            let mut output = io::stderr().lock();
            if clear {
                clear_visible(&mut output, &self.prompt)?;
            }
            if append {
                write!(output, "{}", &self.line.value[before..])?;
            } else {
                self.line.redraw_visible(&mut output, submitted)?;
            }
            // Readline advances the terminal on Enter. If a browser
            // callback wins, closing the unused question emits no newline.
            if submitted {
                write!(output, "\r\n")?;
            }
            output.flush()?;
        }
        if submitted {
            Ok(PromptEvent::Submitted(
                self.line.text().trim_matches(js_space),
            ))
        } else {
            Ok(PromptEvent::Pending)
        }
    }
}

impl Drop for PendingPrompt {
    fn drop(&mut self) {
        if self.hidden_label.is_some() {
            let _ = write!(io::stderr(), "\r\n");
        }
    }
}

fn key_len(byte: u8) -> usize {
    match byte {
        194..=223 => 2,
        224..=239 => 3,
        240..=244 => 4,
        _ => 1,
    }
}

// Readline decodes a malformed UTF-8 prefix as one replacement character.
// Peek before consuming each continuation so the next key (especially
// Ctrl+C, Backspace or Enter) still reaches the prompt's own handler.
fn input_character<'a>(
    first: u8,
    input: &mut impl BufRead,
    bytes: &'a mut [u8; 4],
) -> io::Result<&'a str> {
    bytes[0] = first;
    let len = key_len(first);
    for i in 1..len {
        let Some(&next) = input.fill_buf()?.first() else {
            return Ok("\u{fffd}");
        };
        bytes[i] = next;
        if std::str::from_utf8(&bytes[..=i]).is_err_and(|e| e.error_len().is_some()) {
            return Ok("\u{fffd}");
        }
        input.consume(1);
    }
    Ok(std::str::from_utf8(&bytes[..len]).unwrap_or("\u{fffd}"))
}

#[test]
fn malformed_character_leaves_the_following_key_available() {
    for (bytes, expected) in [
        (&b"\xf0\x9f\x03"[..], "\u{fffd}"),
        (&b"\xf0\x9f\x8c\r"[..], "\u{fffd}"),
        (&b"\xe2\x7f"[..], "\u{fffd}"),
        (&b"\xc3\xa9\r"[..], "é"),
        (&b"\xf0\x9f\x8c\xbf\r"[..], "🌿"),
    ] {
        let mut input = io::BufReader::with_capacity(1, &bytes[1..]);
        let mut line = Line::default();
        line.key(bytes[0], &mut input).unwrap();
        assert_eq!(line.text(), expected);
        assert_eq!(input.fill_buf().unwrap(), &bytes[bytes.len() - 1..]);

        let mut input = io::BufReader::with_capacity(1, &bytes[1..]);
        let mut line = Line::default();
        line.key(27, &mut input).unwrap();
        line.key(bytes[0], &mut input).unwrap();
        assert_eq!(line.text(), "");
        assert_eq!(input.fill_buf().unwrap(), &bytes[bytes.len() - 1..]);
    }
}

/// Setup uses Inquirer's masked widget even on a pipe. Its progress goes
/// to stdout and must never include the actual answer.
pub(crate) fn setup_password(label: &str) -> Result<String> {
    if io::stdin().is_terminal() {
        password(&format!("? {label} "))
    } else {
        validated(label, Feedback::PipedMask, None, |_| Ok(()))
    }
}

struct MaskedPrompt {
    label: String,
    raw_prefix: usize,
    base: usize,
    width: usize,
    column: usize,
    rows_below: usize,
    height: usize,
}

impl MaskedPrompt {
    fn start(label: &str) -> io::Result<Self> {
        let raw_prefix = label.encode_utf16().count() + 3;
        let label: String = label.nfc().collect();
        let base = label.width() + 4;
        write!(io::stdout(), "? {}\x1b[{base}G", label.trim_end())?;
        Ok(Self {
            label,
            raw_prefix,
            base,
            width: 0,
            column: base,
            rows_below: 0,
            height: 1,
        })
    }

    // Readline places tabs at eight-column stops relative to the screen.
    // The mask itself still uses one star per UTF-16 code unit.
    fn cursor_width(&self, text: &str) -> usize {
        let start = self.base - 1;
        let mut parts = text.split('\t');
        let mut column = start + parts.next().unwrap_or_default().width();
        for part in parts {
            column += 8 - column % 8 + part.width();
        }
        column - start
    }

    fn update(&mut self, width: usize, cursor: usize, submitted: Option<&[u8]>) -> io::Result<()> {
        let mut out = io::stdout().lock();
        let column = self.base + cursor;
        if column != self.column {
            write!(out, "\x1b[{column}G")?;
            self.column = column;
        }
        if let Some(mut tail) = submitted {
            // Readline resets the input on Enter. Remaining keys in this
            // chunk can move the caret but cannot answer another question.
            self.column = self.base + width;
            self.draw(&mut out, width, false)?;
            let mut line = Line::default();
            while let Some((&byte, rest)) = tail.split_first() {
                tail = rest;
                let plain = line.sequence.is_empty() && matches!(byte, 32..=126);
                if matches!(byte, b'\r' | b'\n') {
                    line = Line::default();
                } else if line.key(byte, &mut tail).is_err() {
                    break;
                }
                let column = if plain {
                    self.column + 1
                } else {
                    self.base + width + self.cursor_width(&line.value[..line.cursor])
                };
                if column != self.column {
                    write!(out, "\x1b[{column}G")?;
                    self.column = column;
                }
            }
            self.column = self.base + width;
            self.draw(&mut out, width, true)?;
            self.move_down(&mut out)?;
            write!(out, "\n\x1b[?25h")?;
            out.flush()?;
        } else if width != self.width {
            self.draw(&mut out, width, false)?;
        }
        self.width = width;
        Ok(())
    }

    fn move_down(&self, out: &mut impl Write) -> io::Result<()> {
        if self.rows_below > 0 {
            write!(out, "\x1b[{}B", self.rows_below)?;
        }
        Ok(())
    }

    // Inquirer wraps piped prompts at 80 columns. Keep the mask on its
    // own line if filling the first row would split it across more rows.
    fn draw(&mut self, out: &mut impl Write, width: usize, done: bool) -> io::Result<()> {
        const COLS: usize = 80;
        self.move_down(out)?;
        for _ in 1..self.height {
            write!(out, "\x1b[2K\x1b[1A")?;
        }
        write!(
            out,
            "\x1b[2K\x1b[G{} {}",
            if done { "✔" } else { "?" },
            if width == 0 {
                self.label.trim_end()
            } else {
                &self.label
            }
        )?;
        self.height = 1;
        if width > 0 {
            // The final check mark occupies two display columns.
            let prefix = self.base - 1 + usize::from(done);
            let fresh = (prefix + width).div_ceil(COLS) > width.div_ceil(COLS);
            let mut room = if fresh { 0 } else { COLS - prefix % COLS };
            if !fresh {
                write!(out, " ")?;
            }
            let mut left = width;
            let stars = "*".repeat(COLS);
            while left > 0 {
                if room == 0 {
                    writeln!(out)?;
                    self.height += 1;
                    room = COLS;
                }
                let n = room.min(left);
                write!(out, "{}", &stars[..n])?;
                left -= n;
                room -= n;
            }
        }
        let length = self.raw_prefix + width;
        if length.is_multiple_of(COLS) {
            writeln!(out)?;
            self.height += 1;
        }
        self.rows_below = length / COLS;
        if self.rows_below > 0 {
            write!(out, "\x1b[{}A", self.rows_below)?;
        }
        write!(out, "\x1b[{}G", self.column)
    }
}

pub(super) fn password(label: &str) -> Result<String> {
    validated_password(label, |_| Ok(()))
}

pub(crate) fn validated_password(
    label: &str,
    validate: impl Fn(&str) -> Result<()>,
) -> Result<String> {
    validated(label, Feedback::Masked, None, validate)
}

/// Confirmation with a negative default. Tab toggles the editable answer.
/// Plain service confirmations use the ordinary readline prompt instead.
pub(crate) fn confirm_default_no(label: &str) -> Result<bool> {
    let answer = validated(label, Feedback::Confirm, None, |_| Ok(()))?;
    Ok(affirmative(&answer))
}

fn affirmative(answer: &str) -> bool {
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

pub(crate) fn input_default(
    label: &str,
    default: &str,
    validate: impl Fn(&str) -> Result<()>,
) -> Result<String> {
    validated(label, Feedback::Visible, Some(default), validate)
}

fn validated(
    label: &str,
    feedback: Feedback,
    default: Option<&str>,
    validate: impl Fn(&str) -> Result<()>,
) -> Result<String> {
    // Inquirer renders widgets on stdout, even when stderr is redirected.
    edit_line(io::stdout().lock(), label, feedback, default, validate)?.ok_or_else(|| {
        Error(
            "UNKNOWN_ERROR",
            "User force closed the prompt with SIGINT".into(),
        )
    })
}

pub(crate) fn prompt_hidden(label: &str) -> Result<String> {
    prompt(label, Feedback::Hidden)
}

pub(super) fn visible(label: &str) -> Result<String> {
    prompt(label, Feedback::Visible)
}

fn prompt(label: &str, feedback: Feedback) -> Result<String> {
    // Exit only after the terminal and the input buffer have been restored
    // and cleared by the editor's drop guards.
    match edit_line(io::stderr().lock(), label, feedback, None, |_| Ok(()))? {
        Some(answer) => Ok(answer),
        None => std::process::exit(130),
    }
}

// Ctrl+L clears the screen and establishes a new input origin. The next
// redraw restores the edited line and its cursor without changing history.
fn clear_visible(out: &mut impl Write, label: &str) -> io::Result<()> {
    write!(out, "\x1b[1;1H\x1b[0J{label}\x1b[s")
}

// Each mask character occupies one cell. Horizontal CSI commands stop at
// the margin, so use a row movement and an absolute column across wraps.
struct MaskLayout {
    base: usize,
    columns: usize,
}

impl MaskLayout {
    fn new(label: &str) -> Self {
        let columns = rustix::termios::tcgetwinsize(io::stdout())
            .map(|size| usize::from(size.ws_col))
            .unwrap_or_default();
        Self {
            base: label.rsplit('\n').next().unwrap_or_default().width(),
            columns,
        }
    }

    fn finish_row(&self, out: &mut impl Write, width: usize) -> io::Result<()> {
        // A terminal defers wrapping the last cell until the next printable
        // character. Resolve it now so a cursor key can move back immediately.
        if self.columns > 0 && (self.base + width).is_multiple_of(self.columns) {
            write!(out, "\r\n")?;
        }
        Ok(())
    }

    fn move_to(&self, out: &mut impl Write, from: usize, to: usize) -> io::Result<()> {
        if from == to {
            return Ok(());
        }
        if self.columns > 0 {
            let row = (self.base + from) / self.columns;
            let target = (self.base + to) / self.columns;
            if row != target {
                let direction = if target < row { 'A' } else { 'B' };
                return write!(
                    out,
                    "\x1b[{}{direction}\x1b[{}G",
                    row.abs_diff(target),
                    (self.base + to) % self.columns + 1
                );
            }
        }
        write!(
            out,
            "\x1b[{}{}",
            from.abs_diff(to),
            if to < from { 'D' } else { 'C' }
        )
    }
}

fn edit_line<W: Write + IsTerminal>(
    mut output: W,
    label: &str,
    feedback: Feedback,
    mut default: Option<&str>,
    validate: impl Fn(&str) -> Result<()>,
) -> Result<Option<String>> {
    let mut input = io::stdin().lock();
    let terminal = input.is_terminal();
    let _restore = terminal.then(super::choice::raw_input).transpose()?;
    let mut line = Line::default();
    let has_default = default.is_some();
    let inquirer = has_default
        || matches!(
            feedback,
            Feedback::Confirm | Feedback::Masked | Feedback::PipedMask
        );
    let visible = matches!(feedback, Feedback::Visible | Feedback::Confirm);
    // Interpret piped readline keys without printing the input back.
    let piped_question = !terminal && feedback == Feedback::Visible && !has_default;
    let tty = terminal && output.is_terminal();
    let mask = (tty && feedback == Feedback::Masked).then(|| MaskLayout::new(label));
    let draw = |out: &mut W, line: &Line, default: Option<&str>| -> io::Result<()> {
        write!(out, "{label}")?;
        if tty && visible {
            write!(out, "\x1b[s")?;
            if line.value.is_empty()
                && let Some(s) = default
            {
                write!(out, "[{s}]\x1b[u")?;
            } else {
                write!(out, "{}", &*line.value)?;
            }
        } else if let Some(s) = default {
            write!(out, "[{s}] ")?;
        } else if let Some(layout) = &mask {
            let width = line.value.encode_utf16().count();
            write!(out, "{}", "*".repeat(width))?;
            layout.finish_row(out, width)?;
        }
        Ok(())
    };
    let mut piped = if feedback == Feedback::PipedMask {
        Some(MaskedPrompt::start(label)?)
    } else {
        draw(&mut output, &line, default)?;
        None
    };
    let mut masked = 0;
    let mut position = 0;
    loop {
        output.flush()?;
        if piped.is_some() {
            io::stdout().flush()?;
        }
        // A password is submitted only on Enter. An exhausted pipe or
        // Ctrl+D on an empty line closes the prompt without running the
        // rest of setup, even when the question has a default.
        let chunk = input.fill_buf()?;
        let Some((&first, rest)) = chunk.split_first() else {
            return Err(Error("PROMPT_CLOSED", String::new()));
        };
        // Inquirer resolves an answer asynchronously. A SIGINT in the
        // same chunk still cancels it, even after an affirmative Enter.
        // Plain readline questions close synchronously on the first line.
        let interrupted = inquirer && matches!(first, b'\n' | b'\r') && rest.contains(&3);
        if first == 3 {
            // Bulk renewal can continue after Ctrl+C. Discard only the
            // interrupted prompt's buffered input, never a later answer.
            let len = chunk.len();
            input.consume(len);
        } else if (terminal || piped_question || piped.is_some()) && matches!(first, b'\n' | b'\r') {
            // Each readline interface owns its input chunk. A multiline
            // paste must not answer the next question or confirmation.
            let len = chunk.len();
            if let Some(prompt) = &mut piped {
                prompt.update(prompt.width, 0, Some(rest))?;
            }
            input.consume(len);
        } else {
            input.consume(1);
        }
        // An incomplete escape sequence must never swallow Enter or Ctrl+C.
        line.expire_escape();
        let escaped = !line.sequence.is_empty();
        let before = line.value.len();
        let at_end = line.cursor == before;
        if matches!(first, b'\n' | b'\r' | 3) {
            if let Some(layout) = &mask {
                layout.move_to(&mut output, position, masked)?;
            } else if tty && visible {
                if !at_end {
                    line.redraw_visible(&mut output, true)?;
                } else if line.value.is_empty()
                    && let Some(s) = default
                {
                    write!(output, "\x1b[u[{s}]")?;
                }
            }
        }
        match first {
            b'\n' | b'\r' => {
                if terminal || piped_question {
                    write!(output, "\r\n")?;
                }
                if interrupted {
                    return Ok(None);
                }
                let answer = if line.value.is_empty() {
                    default.unwrap_or("")
                } else {
                    line.value.as_str()
                };
                if let Err(Error(_, message)) = validate(answer) {
                    // Keep the editable line and its private kill ring in this question.
                    write!(output, "{}\r\n", message.lines().next().unwrap_or_default())?;
                    line.restart_edit();
                    position = masked;
                    draw(&mut output, &line, default)?;
                    continue;
                }
                if line.value.is_empty()
                    && let Some(value) = default
                {
                    return Ok(Some(value.to_owned()));
                }
                return Ok(Some(std::mem::take(&mut *line.value)));
            }
            3 => {
                if piped.is_some() {
                    write!(io::stdout(), "\n\x1b[?25h")?;
                    io::stdout().flush()?;
                }
                if terminal || piped_question {
                    write!(output, "\r\n")?;
                }
                return Ok(None);
            }
            4 if line.value.is_empty() => {
                if terminal || piped_question {
                    write!(output, "\r\n")?;
                }
                if matches!(feedback, Feedback::Visible | Feedback::Hidden) && !has_default {
                    return Ok(Some(String::new()));
                }
                return Err(Error("PROMPT_CLOSED", String::new()));
            }
            8 | 127 if !escaped && line.value.is_empty() && default.is_some() => {
                default = None;
            }
            12 if !escaped && tty && visible => {
                line.pasted = false;
                clear_visible(&mut output, label)?;
            }
            b'\t' if !escaped && feedback == Feedback::Confirm => {
                let next = if line.value.starts_with(['y', 'Y']) {
                    "No"
                } else {
                    "Yes"
                };
                line.value.clear();
                line.value.push_str(next);
                line.restart_edit();
            }
            b'\t' if !escaped && line.value.is_empty() && has_default => {
                // Tab still requests completion after the suggestion was
                // dismissed. Never insert a literal tab in an empty path.
                if let Some(suggestion) = default.take() {
                    line.value.push_str(suggestion);
                    line.restart_edit();
                }
            }
            b => {
                if line.key(b, &mut input)?.is_none() {
                    continue;
                }
            }
        }
        if (!tty && piped.is_none()) || feedback == Feedback::Hidden {
            continue;
        }
        if visible {
            if !escaped
                && !matches!(first, b'\t' | 30 | 31)
                && at_end
                && line.value.len() > before
                && !(has_default && before == 0)
            {
                // Appending (including paste) only writes the new character.
                write!(output, "{}", &line.value[before..])?;
            } else {
                line.redraw_visible(&mut output, false)?;
                if line.value.is_empty()
                    && let Some(s) = default
                {
                    write!(output, "[{s}]\x1b[u")?;
                }
            }
            continue;
        }
        // Long pasted tokens are generally ASCII. Keep that path linear.
        let (width, cursor) = if !escaped && matches!(first, 32..=126 | 128..=255) {
            let added = if line.value.len() == before + 4 { 2 } else { 1 };
            (masked + added, position + added)
        } else {
            (
                line.value.encode_utf16().count(),
                line.value[..line.cursor].encode_utf16().count(),
            )
        };
        if let Some(prompt) = &mut piped {
            // The mask counts JS UTF-16 code units, the caret counts screen cells.
            let cursor = if !escaped && matches!(first, 32..=126) {
                cursor
            } else {
                prompt.cursor_width(&line.value[..line.cursor])
            };
            prompt.update(width, cursor, None)?;
            masked = width;
            position = cursor;
            continue;
        }
        let layout = mask.as_ref().expect("masked terminal");
        if width != masked {
            if width > masked {
                layout.move_to(&mut output, position, masked)?;
                write!(output, "{}", "*".repeat(width - masked))?;
                layout.finish_row(&mut output, width)?;
            } else {
                layout.move_to(&mut output, position, width)?;
                write!(output, "\x1b[J")?;
            }
            position = width;
            masked = width;
        }
        if cursor != position {
            layout.move_to(&mut output, position, cursor)?;
            position = cursor;
        }
    }
}
