use super::*;
use crate::cli::setup::Questions;

// The JS bridge uses its stdin for the host protocol. A terminal child
// must inherit the CLI's actual streams, including when input is piped.
fn terminal(command: &Value) -> Result<Command> {
    let argv = command["argv"]
        .as_array()
        .and_then(|a| a.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
        .ok_or_else(|| invalid("Invalid terminal command"))?;
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| invalid("Missing terminal command"))?;
    let mut child = Command::new(program);
    child.args(args).current_dir(text(command, "cwd"));
    // Only the plugin's changes cross the channel. The worker starts with
    // the same environment as this process minus the vault credentials.
    for (name, value) in command["changes"].as_object().into_iter().flatten() {
        if let Some(value) = value.as_str() {
            child.env(name, value);
        } else {
            child.env_remove(name);
        }
    }
    child
        .env_remove("AGENTIO_TOKEN")
        .env_remove("AGENTIO_PASSPHRASE")
        .env_remove("AGENTIO_VAULT_KEY");
    Ok(child)
}

// Keep the real terminal in the Rust host. A helper may wait for a later
// helper (or for the plugin to act on its exit status), so never block
// the channel on Child::wait while the hook is active.
#[derive(Default)]
pub(super) struct Helpers(Vec<(u64, std::process::Child)>);

impl Helpers {
    pub fn start(&mut self, id: u64, command: &Value) -> Result<Option<Value>> {
        match terminal(command)?.spawn() {
            Ok(child) => {
                self.0.push((id, child));
                Ok(None)
            }
            // Let the hook distinguish a native spawn failure from a nonzero exit.
            Err(err) => match err.raw_os_error() {
                Some(errno) => Ok(Some(json!({"errno": -errno}))),
                None => Err(err.into()),
            },
        }
    }

    pub fn wait_for_input(&mut self, host: &mut Host) -> Result<()> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        while !self.0.is_empty() {
            for i in (0..self.0.len()).rev() {
                if let Some(status) = self.0[i].1.try_wait()? {
                    let (id, _) = self.0.swap_remove(i);
                    host.respond(id, reply(Ok(crate::cli::child_exit_code(status).into())))?;
                }
            }
            if self.0.is_empty() || !host.channel.buffer().is_empty() {
                break;
            }
            let mut socket = [PollFd::new(host.channel.get_ref(), PollFlags::IN)];
            let interval = Timespec {
                tv_sec: 0,
                tv_nsec: 10_000_000,
            };
            match poll(&mut socket, Some(&interval)) {
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) => break,
                Err(err) => return Err(std::io::Error::from(err).into()),
            }
        }
        Ok(())
    }
}

impl Drop for Helpers {
    fn drop(&mut self) {
        for (_, child) in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn answer(questions: &mut Questions, msg: &Value) -> Result<Value> {
    if let Some(spec) = msg.get("ask") {
        return questions.ask(spec).map(Value::from);
    }
    if let Some(label) = msg["prompt"].as_str() {
        if msg["secret"] == true {
            return questions.password(label).map(Value::from);
        }
        let space = if label.ends_with(' ') { "" } else { " " };
        return questions
            .visible(&format!("{label}{space}"))
            .map(Value::from);
    }
    if let Some(label) = msg["confirm"].as_str() {
        return questions.confirm(label).map(Value::from);
    }
    Err(invalid("Invalid plugin setup request"))
}

pub(super) fn respond(questions: &mut Questions, msg: &Value) -> Result<Value> {
    // Return validation errors to the plugin so it can catch and retry a question.
    match answer(questions, msg) {
        // EOF ends the invocation. Do not let a plugin mistake it for a
        // validation failure and retry forever or save fallback credentials.
        Err(e @ Error("PROMPT_CLOSED", _)) => Err(e),
        result => Ok(reply(result)),
    }
}

pub(super) fn reply(answer: Result<Value>) -> Value {
    match answer {
        Ok(value) => json!({"answer":value}),
        Err(Error(code, detail)) => {
            let (message, suggestion) = detail
                .split_once("\nSuggestion: ")
                .map_or((detail.as_str(), None), |(m, s)| (m, Some(s)));
            json!({"code":code,"error":message,"suggestion":suggestion})
        }
    }
}

pub fn setup(cat: &Value, id: &str, a: &Args) -> Result<profiles::SetupResult> {
    let (file, spec) = plugin(cat, id);
    if !spec["profile"].is_object() {
        return Err(invalid("This plugin does not use profiles"));
    }
    let mut opts = options(a, cat);
    opts["noBrowser"] = json!(a.has("no-browser"));
    let mut result = invoke(file, json!({"action":"setup","options":opts}))?;
    if !result["credentials"].is_object() {
        return Err(config("Invalid setup credentials"));
    }
    let credentials = result["credentials"].take();
    Ok(profiles::SetupResult::from_suggestion(
        result.get("suggestedProfileName").cloned(),
        credentials,
        result["info"].as_str(),
    ))
}
