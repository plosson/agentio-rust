//! Shared setup questions for native services and the SDK bridge.
use super::*;
use crate::google::{items, text};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io::{self, BufRead, IsTerminal};

pub(crate) fn question(label: &str, secret: bool) -> Result<String> {
    if secret {
        return super::editor::password(label);
    }
    Questions::default().visible(label)
}

// Bun closes the readline interface on a password submission or on EOF.
// A subsequent question on an exhausted pipe ends this setup invocation.
#[derive(Default)]
pub(crate) struct Questions {
    check_eof: bool,
}

impl Questions {
    pub(crate) fn password(&mut self, label: &str) -> Result<String> {
        let answer = super::editor::setup_password(label)?;
        self.check_eof = !io::stdin().is_terminal();
        Ok(answer)
    }

    pub(crate) fn confirm(&mut self, label: &str) -> Result<bool> {
        let line = self.visible(&format!("{label} (y/n): "))?;
        Ok(matches!(line.to_ascii_lowercase().as_str(), "y" | "yes"))
    }

    pub(crate) fn visible(&mut self, label: &str) -> Result<String> {
        // Check before printing the question. If the writer is still open,
        // closing it in response to this prompt is a fresh readline EOF
        // (a blank answer), even when the previous question was a password.
        let exhausted = if std::mem::take(&mut self.check_eof) {
            let mut input = io::stdin().lock();
            let mut fds = [PollFd::new(&input, PollFlags::IN)];
            // A writer flushing the password and immediately closing its
            // pipe can still be scheduled between write and close. Allow
            // that hangup to arrive before offering the next default.
            let grace = Timespec {
                tv_sec: 0,
                tv_nsec: 10_000_000,
            };
            poll(&mut fds, Some(&grace)).map_err(io::Error::from)? != 0
                && input.fill_buf()?.is_empty()
        } else {
            false
        };
        // Readline enables editing based on the output terminal, even
        // when a script supplies the keystrokes over a pipe.
        if io::stderr().is_terminal() {
            return match super::editor::visible(label) {
                Ok(answer) => Ok(answer.trim_matches(js_space).to_owned()),
                Err(Error("PROMPT_CLOSED", _)) if !exhausted && !io::stdin().is_terminal() => {
                    eprintln!();
                    self.check_eof = true;
                    Ok(String::new())
                }
                Err(error) => Err(error),
            };
        }
        eprint!("{label}");
        if exhausted {
            return Err(Error("PROMPT_CLOSED", String::new()));
        }
        match piped_answer(&mut io::stdin().lock())? {
            Some(answer) => Ok(answer),
            None => {
                self.check_eof = true;
                Ok(String::new())
            }
        }
    }
}

// Bun opens a new readline interface for each question. Only a terminated
// line counts as an answer. Closing the interface drops any additional
// lines in the same input chunk, so they cannot confirm a later action.
fn piped_answer(input: &mut impl BufRead) -> Result<Option<String>> {
    let mut line = zeroize::Zeroizing::new(Vec::new());
    loop {
        let chunk = input.fill_buf()?;
        if chunk.is_empty() {
            eprintln!();
            return Ok(None);
        }
        let end = chunk.iter().position(|b| matches!(b, b'\r' | b'\n'));
        let len = chunk.len();
        line.extend_from_slice(&chunk[..end.unwrap_or(len)]);
        input.consume(len);
        if end.is_some() {
            return Ok(Some(
                String::from_utf8_lossy(&line)
                    .trim_matches(js_space)
                    .to_owned(),
            ));
        }
    }
}

/// Keep watching a sign-in process while waiting for a hidden answer. A
/// background reader could consume the next prompt after cancellation.
pub(crate) fn pending_secret(label: &str, mut check: impl FnMut() -> Result<()>) -> Result<String> {
    let stdin = io::stdin();
    let terminal = stdin.is_terminal();
    let mut prompt = if terminal {
        Some(PendingPrompt::secret(label)?)
    } else {
        eprint!("? {label}: ");
        None
    };
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    let mut input = stdin.lock();
    loop {
        check()?;
        let mut fds = [PollFd::new(&input, PollFlags::IN)];
        if poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: 0,
                tv_nsec: 100_000_000,
            }),
        )
        .map_err(io::Error::from)?
            == 0
        {
            continue;
        }
        let chunk = input.fill_buf()?;
        let end = chunk
            .iter()
            .position(|&b| b == b'\n' || (terminal && b == b'\r'));
        let used = end.map_or(chunk.len(), |i| i + 1);
        if let Some(editor) = &mut prompt {
            let event = editor.feed(&chunk[..used])?;
            input.consume(used);
            match event {
                PromptEvent::Closed => return Err(invalid("Sign-in cancelled")),
                PromptEvent::Submitted(answer) => return Ok(answer.to_owned()),
                PromptEvent::Pending => continue,
            }
        }
        bytes.extend_from_slice(&chunk[..end.unwrap_or(chunk.len())]);
        input.consume(used);
        if bytes.len() > 64 * 1024 {
            return Err(invalid(format!("{label} is too long")));
        }
        if end.is_some() || used == 0 {
            return std::str::from_utf8(&bytes)
                .map(|s| s.trim_matches(js_space).to_owned())
                .map_err(|_| invalid(format!("Invalid {label}")));
        }
    }
}

pub(crate) fn ask(spec: &Value) -> Result<String> {
    answer_or_ask(spec, None)
}

/// Provider selections use the stable identifier as the answer. Display
/// labels can repeat, and their order can change between sign-ins.
pub(crate) fn select_by_id<'a>(
    label: &str,
    entries: &'a [Value],
    display: impl Fn(&Value) -> Result<String>,
) -> Result<&'a Value> {
    let choices = entries
        .iter()
        .map(|v| {
            let mut choice = serde_json::json!({"label":display(v)?});
            if let Some(id) = v.get("id") {
                choice["value"] = id.clone();
            }
            Ok(choice)
        })
        .collect::<Result<Vec<_>>>()?;
    let id = ask(&serde_json::json!({"label":label,"kind":"choice","choices":choices}))?;
    entries
        .iter()
        .find(|row| row["id"] == id)
        .ok_or_else(|| invalid(format!("Unknown {label}")))
}

/// A supplied flag is checked exactly like a typed answer, without prompting
/// or silently substituting a default for an explicitly empty flag.
pub(crate) fn answer_or_ask(spec: &Value, given: Option<&str>) -> Result<String> {
    Questions::default().answer_or_ask(spec, given)
}

impl Questions {
    pub(crate) fn answer_or_ask(&mut self, spec: &Value, given: Option<&str>) -> Result<String> {
        match given {
            Some(value) => check_answer(spec, value),
            None => self.ask(spec),
        }
    }

    pub(crate) fn ask(&mut self, spec: &Value) -> Result<String> {
        let label = text(spec, "label");
        let kind = text(spec, "kind");
        let choices = items(spec, "choices");
        let default = spec["default"].as_str();
        let answer = match kind {
            "choice" => {
                if !io::stdin().is_terminal()
                    && let Some(value) = default
                {
                    value.into()
                } else {
                    // Inquirer compares the original values. A numeric or null
                    // provider ID cannot match an absent default.
                    let initial = choices
                        .iter()
                        .position(|v| v.get("value") == spec.get("default"))
                        .unwrap_or_default();
                    let labels = choices
                        .iter()
                        .map(|v| text(v, "label").into())
                        .collect::<Vec<_>>();
                    let index = select_default(label, &labels, initial)?;
                    match choices[index].get("value") {
                        Some(Value::String(value)) => value.clone(),
                        missing @ (None | Some(Value::Null)) => {
                            return Err(js_missing_object(missing, "answer.trim"));
                        }
                        Some(_) => {
                            return Err(Error(
                                "UNKNOWN_ERROR",
                                "answer.trim is not a function. (In 'answer.trim()', 'answer.trim' is undefined)".into(),
                            ));
                        }
                    }
                }
            }
            "secret" => self.password(label)?,
            _ => {
                if let Some(help) = spec["help"].as_str().filter(|s| !s.is_empty()) {
                    eprintln!("{help}")
                }
                let hint = default
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(" [{s}]"))
                    .unwrap_or_default();
                self.visible(&format!("? {label}{hint}: "))?
            }
        };
        let value = if answer.trim_matches(js_space).is_empty() {
            default.unwrap_or_default()
        } else {
            &answer
        };
        check_answer(spec, value)
    }
}

fn check_answer(spec: &Value, value: &str) -> Result<String> {
    let value = value.trim_matches(js_space);
    let label = text(spec, "label");
    let kind = text(spec, "kind");
    let choices = items(spec, "choices");
    if value.is_empty() {
        if spec["required"] == false {
            return Ok(String::new());
        }
        return Err(invalid(format!("{label} is required")));
    }
    match kind {
        "url" => return server_answer(label, value),
        "email" => {
            let valid = value
                .split_once('@')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
                && !value.contains(js_space);
            if !valid {
                return Err(invalid(format!("{label} must be an email address")));
            }
        }
        "choice" if !choices.iter().any(|c| c["value"] == value) => {
            let allowed = choices
                .iter()
                .map(|c| match c.get("value") {
                    None | Some(Value::Null) => String::new(),
                    Some(value) => js_label(value),
                })
                .collect::<Vec<_>>()
                .join(", ");
            return Err(invalid(format!("{label} must be one of: {allowed}")));
        }
        _ => (),
    }
    Ok(value.into())
}
