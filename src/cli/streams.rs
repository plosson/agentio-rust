//! Console output shared by built-in commands. A closed pipeline must not
//! panic, or bypass normal cleanup of a command's temporary files.
use std::fmt;
use std::io::{self, IsTerminal, Write};
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

static OUTPUT_FAILED: AtomicBool = AtomicBool::new(false);

pub(crate) enum Output {
    Line,
    Text,
    Help,
}

pub(crate) fn help(text: &str) {
    stdout(format_args!("{text}"), Output::Help)
}

pub(crate) fn version() {
    help(concat!(env!("CARGO_PKG_VERSION"), "\n"))
}

pub(crate) fn stdout(args: fmt::Arguments<'_>, output: Output) {
    let mut out = io::stdout().lock();
    let result = if matches!(output, Output::Line) {
        writeln!(out, "{args}")
    } else {
        out.write_fmt(args).and_then(|_| out.flush())
    };
    if let Err(e) = result {
        // Commander exits immediately on explicit help and version.
        if matches!(output, Output::Help) && e.kind() == io::ErrorKind::BrokenPipe {
            return;
        }
        if !OUTPUT_FAILED.swap(true, Ordering::Relaxed) {
            let mut err = io::stderr().lock();
            if e.kind() == io::ErrorKind::BrokenPipe {
                let _ = writeln!(err, "EPIPE: broken pipe, write");
            } else {
                let _ = writeln!(err, "Cannot write to stdout: {e}");
            }
        }
    }
}

/// A consumer must receive the challenge or listening address before we
/// start polling or serving. Propagate failure through normal cleanup and
/// avoid trying to print a second JSON error to the same closed pipe.
pub(crate) fn progress(event: &serde_json::Value) -> super::Result<()> {
    println!("{}", super::js_json(event, false));
    check_output()
}

pub(crate) fn check_output() -> super::Result<()> {
    if output_failed() {
        return Err(super::Error("OUTPUT_FAILED", String::new()));
    }
    Ok(())
}

pub(crate) fn output_failed() -> bool {
    OUTPUT_FAILED.load(Ordering::Relaxed)
}

pub(crate) fn raw_stderr(args: fmt::Arguments<'_>) {
    let _ = io::stderr().lock().write_fmt(args);
}

pub(crate) fn stderr(args: fmt::Arguments<'_>, console: bool) {
    static BOLD: OnceLock<bool> = OnceLock::new();
    let mut err = io::stderr().lock();
    let bold = console
        && *BOLD.get_or_init(|| {
            err.is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
        });
    if bold {
        let text = args.to_string();
        if !text.is_empty() {
            let _ = writeln!(err, "\x1b[1m{text}\x1b[22m");
            return;
        }
        let _ = writeln!(err);
    } else {
        let _ = writeln!(err, "{args}");
    }
}
