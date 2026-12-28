//! Readline undo and redo are local to one question. Store inverse edits
//! instead of copying a growing password once per keystroke.
use std::{collections::VecDeque, ops::Range};
use zeroize::Zeroizing;

const LIMIT: usize = 2048;

struct Edit {
    // None restores an entire line after an intervening edit.
    span: Option<Range<usize>>,
    text: Zeroizing<String>,
    cursor: usize,
}

impl Edit {
    fn inverse(value: &str, cursor: usize, removed: Range<usize>, added: usize) -> Self {
        Self {
            span: Some(removed.start..removed.start + added),
            text: Zeroizing::new(value[removed].to_owned()),
            cursor,
        }
    }

    fn apply(self, value: &mut String, cursor: &mut usize) -> Edit {
        let span = self.span.unwrap_or(0..value.len());
        let inverse = Self::inverse(value, *cursor, span.clone(), self.text.len());
        value.replace_range(span, &self.text);
        *cursor = self.cursor;
        inverse
    }
}

#[derive(Default)]
pub(super) struct History {
    undo: VecDeque<Edit>,
    redo: VecDeque<Edit>,
}

impl History {
    pub fn record(&mut self, value: &str, cursor: usize, removed: Range<usize>, added: usize) {
        // Bun retains redo after typing something new. Only the next redo
        // depends on the text being changed, so detach that one delta.
        if let Some(next) = self.redo.back_mut()
            && let Some(span) = next.span.take()
        {
            let mut target = Zeroizing::new(value.to_owned());
            target.replace_range(span, &next.text);
            next.text = target;
        }
        Self::push(&mut self.undo, Edit::inverse(value, cursor, removed, added));
    }

    fn push(stack: &mut VecDeque<Edit>, edit: Edit) {
        if stack.len() == LIMIT {
            stack.pop_front();
        }
        stack.push_back(edit);
    }

    pub fn restore(&mut self, value: &mut String, cursor: &mut usize, redo: bool) {
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some(edit) = from.pop_back() {
            Self::push(to, edit.apply(value, cursor));
        }
    }

    // Alt+Y changes the preceding paste. Undo removes the entire paste.
    pub fn replace_paste(&mut self) {
        self.undo.pop_back();
    }
}

#[test]
fn long_paste_keeps_the_last_2048_edits() {
    let mut line = super::Line::default();
    for byte in "x".repeat(65536).bytes() {
        line.key(byte, &mut std::io::empty()).unwrap();
    }
    assert_eq!(line.history.undo.len(), 2048);
    assert!(line.history.undo.iter().all(|edit| edit.text.is_empty()));
    for byte in [31; 2050] {
        line.key(byte, &mut std::io::empty()).unwrap();
    }
    assert_eq!(line.text().len(), 65536 - 2048);
    for byte in [30; 2050] {
        line.key(byte, &mut std::io::empty()).unwrap();
    }
    assert_eq!(line.text().len(), 65536);
}

#[test]
#[ignore = "uses Bun readline in the Docker development image"]
fn compare_bun_readline() {
    let output = std::process::Command::new("bun")
        .arg("tests/readline.ts")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cases = String::from_utf8(output.stdout).unwrap();
    assert_eq!(cases.lines().count(), 4 + 128 + 6 * 10 * 6 + 5 * 10 * 3);
    for (i, case) in cases.lines().enumerate() {
        let edits: Vec<(String, String, usize)> = serde_json::from_str(case).unwrap();
        let mut line = super::Line::default();
        for (j, (key, text, cursor)) in edits.iter().enumerate() {
            let mut input = key.as_bytes();
            while let Some((&byte, rest)) = input.split_first() {
                input = rest;
                line.key(byte, &mut input).unwrap();
            }
            assert_eq!(
                (line.text(), line.cursor),
                (text.as_str(), *cursor),
                "case {i} step {j}: {key:?}"
            );
        }
    }
}
