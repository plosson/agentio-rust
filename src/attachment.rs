//! Naming and output rules shared by Slack, Google Chat and Gmail downloads.
use crate::cli::{Error, Result, js_space, paths};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

pub(crate) fn safe(raw: &str, sender: bool) -> String {
    let cleaned = raw
        .nfc()
        .filter(|c| !c.is_ascii_control())
        .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .collect::<String>();
    let cleaned = cleaned
        .split(js_space)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let name = cleaned.trim_start_matches('.').trim_end_matches([' ', '.']);
    if name.is_empty() {
        return if sender { "unknown" } else { "attachment" }.into();
    }
    let limit = if sender { 60 } else { 120 };
    let mut name = if name.encode_utf16().count() > limit {
        let ext = name
            .rfind('.')
            .map(|i| &name[i..])
            .filter(|s| s.encode_utf16().count() <= 10)
            .unwrap_or("");
        // JavaScript slices UTF-16 code units. A split surrogate becomes
        // a replacement character when written as a UTF-8 filesystem path.
        let budget = limit - ext.encode_utf16().count();
        let stem = String::from_utf16_lossy(&name.encode_utf16().take(budget).collect::<Vec<_>>());
        format!("{}{ext}", stem.trim_end_matches(js_space))
    } else {
        name.to_owned()
    };
    if sender {
        name = name.replace(' ', "-")
    }
    name
}

pub(crate) fn message_filename(time: &str, sender: &str, filename: &str) -> String {
    let date = time
        .get(..10)
        .filter(|s| {
            s.bytes().enumerate().all(|(i, b)| match i {
                4 | 7 => b == b'-',
                _ => b.is_ascii_digit(),
            })
        })
        .unwrap_or("unknown-date");
    format!("{date}_{}_{}", safe(sender, true), safe(filename, false))
}

pub(crate) fn unique(base: &str, used: &mut HashSet<String>) -> String {
    let mut name = base.to_owned();
    let mut n = 2;
    while !used.insert(name.to_lowercase()) {
        name = match base.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
            _ => format!("{base} ({n})"),
        };
        n += 1;
    }
    name
}

pub(crate) fn file_error(path: &Path, op: &str, err: std::io::Error) -> Error {
    use std::io::ErrorKind::*;
    let reason = match err.kind() {
        AlreadyExists if op == "open" => "ENOTDIR: not a directory",
        AlreadyExists => "EEXIST: file already exists",
        NotADirectory => "ENOTDIR: not a directory",
        IsADirectory => "EISDIR: illegal operation on a directory",
        InvalidFilename => "ENAMETOOLONG: name too long",
        NotFound => "ENOENT: no such file or directory",
        PermissionDenied => "EACCES: permission denied",
        _ => return Error("UNKNOWN_ERROR", err.to_string()),
    };
    Error(
        "UNKNOWN_ERROR",
        format!("{reason}, {op} '{}'", path.display()),
    )
}

pub(crate) fn mkdir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|e| file_error(dir, "mkdir", e))
}

pub(crate) fn save(path: &Path, source: impl std::io::Read) -> Result<u64> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| file_error(path, "open", e))?;
    }
    save_in_existing_dir(path, source)
}

/// Drive and Workspace exports require an existing destination directory.
pub(crate) fn save_in_existing_dir(path: &Path, mut source: impl std::io::Read) -> Result<u64> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let open = |e| file_error(path, "open", e);
    let write = |e| file_error(path, "write", e);
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(open)?;
    let n = std::io::copy(&mut source, &mut tmp).map_err(write)?;
    tmp.as_file().sync_all().map_err(write)?;
    tmp.persist(path).map_err(|e| open(e.error))?;
    Ok(n)
}

fn csv(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => v.to_string(),
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}
pub(crate) fn manifests(
    dir: &Path,
    columns: &[&str],
    entries: &[Value],
) -> Result<(PathBuf, PathBuf)> {
    let mut body = format!("{}\n", columns.join(","));
    for entry in entries {
        body.push_str(
            &columns
                .iter()
                .map(|k| csv(&entry[*k]))
                .collect::<Vec<_>>()
                .join(","),
        );
        body.push('\n');
    }
    let jsonfile = paths::normalized(dir.join("manifest.json"));
    let csvfile = paths::normalized(dir.join("manifest.csv"));
    let mut json = serde_json::to_vec_pretty(entries).expect("JSON values serialize");
    json.push(b'\n');
    save(&jsonfile, json.as_slice())?;
    save(&csvfile, body.as_bytes())?;
    Ok((jsonfile, csvfile))
}

#[test]
fn failed_stream_preserves_previous_download() {
    use std::io::{self, Read};
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("report");
    save(&target, &b"original"[..]).unwrap();
    let partial = &b"partial"[..];
    struct Interrupted;
    impl Read for Interrupted {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }
    assert!(save(&target, partial.chain(Interrupted)).is_err());
    assert_eq!(std::fs::read(target).unwrap(), b"original");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
