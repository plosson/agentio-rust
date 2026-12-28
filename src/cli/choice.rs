use super::editor::{Key, Line};
use super::*;
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};
use std::io::{self, BufRead, IsTerminal, Write};
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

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
    let label = clean(label);
    let heading = format!("? {label}");
    let mut menu = Menu::default();
    let cursor = Cursor::hide();
    let mut previous = None;
    let mut changed = true;
    loop {
        if changed || previous != Some(index) {
            menu.render(&heading, &names, index, multiple.then_some(&checked));
            // A closed reader cannot show the choices. Restore the terminal
            // instead of blocking for an answer to an invisible question.
            streams::check_output()?;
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
                drop(cursor);
                drop(restore);
                println!();
                return Err(Error(
                    "UNKNOWN_ERROR",
                    "User force closed the prompt with SIGINT".into(),
                ));
            }
            4 if search.text().is_empty() => {
                // Ctrl+D closes an empty readline prompt without committing
                // the highlighted option. With text it acts as Delete.
                drop(cursor);
                drop(restore);
                println!();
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
                let answer = selected
                    .iter()
                    .map(|&i| names[i].as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                menu.finish(&label, &answer);
                streams::check_output()?;
                drop(cursor);
                drop(restore);
                if selected.is_empty() {
                    return Err(invalid("At least one option must be selected"));
                }
                return Ok(selected);
            }
            _ => {}
        }
        search.expire_escape();
        let Some(key) = search.key(byte, &mut input)? else {
            continue;
        };
        last_key = Instant::now();
        match key {
            // rxvt uses lowercase CSI and SS3 suffixes for modified arrows.
            Key::Up | Key::Down => {
                if !multiple {
                    search.clear();
                }
                index = if matches!(key, Key::Up) {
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
                if matches!(key, Key::Plain(b'0'..=b'9') | Key::Meta(b'0'..=b'9'))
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
    // A Meta digit has a number key name but inserts no text. Inquirer
    // treats Number("") as zero and leaves the highlighted choice alone.
    if value.is_empty() {
        return Some(0.);
    }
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

// Like Inquirer, use the interactive input to decide whether to redraw.
// stdout may reach the terminal via a pipe such as tee.
struct Cursor;
impl Cursor {
    fn hide() -> Self {
        print!("\x1b[?25l");
        Self
    }
}
impl Drop for Cursor {
    fn drop(&mut self) {
        let _ = io::stdout().write_all(b"\x1b[?25h");
        let _ = io::stdout().flush();
    }
}

fn wrap(name: &str, columns: usize, mut used: usize) -> Vec<&str> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut offset = 0;
    for word in name.split_inclusive(' ') {
        // Start a fresh line when the word would otherwise need
        // an extra row. Split only at whole graphemes, including emoji.
        let width = word.trim_end_matches(' ').width();
        if width > 0 && (used + width).div_ceil(columns) > width.div_ceil(columns) {
            rows.push(name[start..offset].trim_end());
            start = offset;
            used = 0;
        }
        for cluster in word.graphemes(true) {
            let cells = cluster.width();
            if used + cells > columns {
                rows.push(name[start..offset].trim_end());
                start = offset;
                used = 0;
            }
            used += cells;
            offset += cluster.len();
        }
    }
    rows.push(name[start..].trim_end());
    rows
}

// Inquirer paginates terminal rows. Store slices into the original labels so
// paging never changes the indices used by search, shortcuts or vault export.
#[derive(Default)]
struct Menu<'a> {
    columns: usize,
    starts: Vec<usize>,
    rows: Vec<(usize, &'a str)>,
    previous_rows: usize,
}

impl<'a> Menu<'a> {
    fn layout(&mut self, names: &'a [String], columns: usize, multiple: bool) {
        self.columns = columns;
        self.starts.clear();
        self.rows.clear();
        for (index, name) in names.iter().enumerate() {
            self.starts.push(self.rows.len());
            let prefix = if multiple { 3 } else { 2 };
            self.rows.extend(
                wrap(name, columns, prefix)
                    .into_iter()
                    .map(|line| (index, line)),
            );
        }
        self.starts.push(self.rows.len());
    }

    fn page(&self, index: usize, checked: Option<&[bool]>, height: usize) -> Vec<String> {
        let first = self.starts[index];
        let last = self.starts[index + 1];
        // Center the first row when possible, shifting the window down to
        // fit the rest of the highlighted choice before showing neighbors.
        let top = first
            .saturating_sub(height / 2)
            .max(last.saturating_sub(height).min(first))
            .min(self.rows.len().saturating_sub(height));
        let mut lines = Vec::new();
        for (offset, &(i, text)) in self.rows.iter().enumerate().skip(top).take(height) {
            if offset == self.starts[i] {
                let focus = if i == index { "❯" } else { " " };
                let mark = match checked {
                    None => "",
                    Some(items) if items[i] => "◉",
                    Some(_) => "◯",
                };
                lines.push(format!("{focus}{mark} {text}"));
            } else {
                lines.push(text.to_owned());
            }
        }
        lines
    }

    // The cursor is on the footer. Replace the whole picker, including
    // the wrapped heading, with the submitted labels in selection order.
    fn clear(&self) {
        if self.previous_rows > 0 {
            print!("\r\x1b[{}A\x1b[0J", self.previous_rows);
        }
    }

    fn finish(&self, label: &str, answer: &str) {
        self.clear();
        let space = if answer.is_empty() { "" } else { " " };
        let summary = format!("✔ {label}{space}{answer}");
        // The terminal can be resized between the last repaint and Enter.
        // Keep the summary on one logical line for redirected output.
        let columns = rustix::termios::tcgetwinsize(io::stdout())
            .map(|size| usize::from(size.ws_col))
            .unwrap_or_default();
        if columns == 0 {
            print!("{summary}\r\n");
        } else {
            // Inquirer's string-width counts the check mark as two cells.
            let extra = 2usize.saturating_sub("✔".width());
            print!("{}\r\n", wrap(&summary, columns.max(3), extra).join("\r\n"));
        }
    }

    fn render(
        &mut self,
        heading: &str,
        names: &'a [String],
        index: usize,
        checked: Option<&[bool]>,
    ) {
        use std::fmt::Write;
        let size = rustix::termios::tcgetwinsize(io::stdout()).ok();
        let columns = size.as_ref().map_or(0, |s| usize::from(s.ws_col));
        let columns = if columns == 0 { 80 } else { columns.max(3) };
        let shortcuts = if checked.is_some() {
            "↑↓ navigate • space select • a all • i invert • ⏎ submit"
        } else {
            "↑↓ navigate • ⏎ select"
        };
        let title = wrap(heading, columns, 0);
        let help = wrap(shortcuts, columns, 0);
        let height = match size.as_ref().map_or(0, |s| usize::from(s.ws_row)) {
            0 => 7,
            rows => rows.saturating_sub(title.len() + help.len() + 1).clamp(1, 7),
        };
        if columns != self.columns {
            self.layout(names, columns, checked.is_some());
        }
        let lines = self.page(index, checked, height);
        self.clear();
        self.previous_rows = title.len() + lines.len() + help.len();
        let mut frame = title.join("\r\n");
        frame.push_str("\r\n");
        for line in lines {
            write!(frame, "{line}\r\n").unwrap();
        }
        frame.push_str("\r\n");
        frame.push_str(&help.join("\r\n"));
        print!("{frame}");
    }
}

#[test]
fn menu_rows_keep_graphemes_and_focus_on_resize() {
    let names = ["first".into(), "ab👩‍💻e\u{301}界xy".into(), "last".into()];
    let mut menu = Menu::default();
    menu.layout(&names, 7, false);
    assert_eq!(menu.page(1, None, 2), ["❯ ab👩‍💻e\u{301}", "界xy"]);
    menu.layout(&names, 20, false);
    assert_eq!(menu.page(1, None, 2), ["  first", "❯ ab👩‍💻e\u{301}界xy"]);
    let tall = ["x".repeat(26), "end".into()];
    let checked = [true, false];
    menu.layout(&tall, 8, true);
    assert_eq!(menu.page(0, Some(&checked), 2), ["❯◉ xxxxx", "xxxxxxxx"]);
    assert_eq!(menu.page(1, Some(&checked), 2), ["xxxxx", "❯◯ end"]);
}
