//! Naming and output rules for downloaded files.
use crate::cli::{Error, Result, js_json, js_label, js_space, paths};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// Stage user-requested media in a private directory on the destination
/// filesystem. Bun creates the final file with 0666 filtered by the caller's
/// umask. Keep the directory guard alive until persist_noclobber succeeds.
pub(crate) fn stage_media(
    parent: &Path,
) -> std::io::Result<(tempfile::TempDir, tempfile::NamedTempFile)> {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::cli::paths::private_tempdir_in(parent, ".tmp")?;
    let file = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o666))
        .tempfile_in(dir.path())?;
    Ok((dir, file))
}

/// Only strings can be normalized into filesystem names. A typed API
/// value can still be displayed in a message without becoming a path.
pub(crate) fn filename(value: &Value) -> Result<&str> {
    value.as_str().ok_or_else(|| Error("UNKNOWN_ERROR",r#"input.normalize is not a function. (In 'input.normalize("NFC")', 'input.normalize' is undefined)"#.into()))
}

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

/// Names are reserved in message order, even during concurrent downloads.
/// Keep the next suffix per collision pattern so a batch of identical names
/// does not have to probe every preceding name again.
#[derive(Default)]
pub(crate) struct AttachmentNames {
    used: HashSet<String>,
    next: HashMap<String, usize>,
}

fn parts(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

impl AttachmentNames {
    pub fn reserve(&mut self, base: &str) -> String {
        if self.used.insert(base.to_lowercase()) {
            return base.to_owned();
        }
        let (stem, ext) = parts(base);
        // Lowercase the whole candidate. A suffix can change contextual
        // Unicode casing, for instance a Greek sigma before the extension.
        let key = format!("{stem} (2){ext}").to_lowercase();
        let next = self.next.entry(key).or_insert(2);
        loop {
            let name = format!("{stem} ({next}){ext}");
            *next += 1;
            if self.used.insert(name.to_lowercase()) {
                return name;
            }
        }
    }

    /// Drive may supply the export extension after a provisional name
    /// was reserved. Reopen any gap, including an explicit "file (2).txt".
    pub fn release(&mut self, name: &str) -> bool {
        let lower = name.to_lowercase();
        if !self.used.remove(&lower) {
            return false;
        }
        let (stem, ext) = parts(&lower);
        if let Some((base, suffix)) = stem.strip_suffix(')').and_then(|s| s.rsplit_once(" ("))
            && let Ok(n) = suffix.parse::<usize>()
            && n >= 2
            && n.to_string() == suffix
            && let Some(next) = self.next.get_mut(&format!("{base} (2){ext}"))
        {
            *next = (*next).min(n);
        }
        true
    }
}

pub(crate) use paths::file_error;

pub(crate) fn mkdir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|e| file_error(dir, "mkdir", e))
}

pub(crate) fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| file_error(path, "open", e))?;
    }
    Ok(())
}

pub(crate) fn save(path: &Path, source: impl std::io::Read) -> Result<u64> {
    ensure_parent(path)?;
    save_in_existing_dir(path, source)
}

/// A sender-provided name must never be followed through a local symlink.
/// Only an explicit output file can be safely opened in place.
pub(crate) enum Download {
    Explicit(PathBuf),
    Named(PathBuf),
}

impl Download {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Explicit(path) | Self::Named(path) => path,
        }
    }

    pub(crate) fn write(&self, source: impl std::io::Read) -> Result<u64> {
        match self {
            Self::Explicit(path) => {
                ensure_parent(path)?;
                write_download(path, source)
            }
            Self::Named(path) => save(path, source),
        }
    }
}

/// For explicit writeFile destinations, finish reading before opening
/// the target. Truncating in place preserves existing links and permissions.
/// Keep memory bounded even for large archives.
pub(crate) fn write_download(path: &Path, source: impl std::io::Read) -> Result<u64> {
    write_staged(path, stage_download(source)?)
}

pub(crate) fn stage_download(mut source: impl std::io::Read) -> Result<tempfile::SpooledTempFile> {
    use std::io::Seek;
    let mut spool = tempfile::spooled_tempfile(1024 * 1024);
    std::io::copy(&mut source, &mut spool)
        .map_err(|e| crate::services::body_disconnect(&e).unwrap_or_else(|| e.into()))?;
    spool.rewind()?;
    Ok(spool)
}

/// The source has already been fully downloaded and validated.
pub(crate) fn write_staged(path: &Path, mut source: impl std::io::Read) -> Result<u64> {
    let mut dest = std::fs::File::create(path).map_err(|e| file_error(path, "open", e))?;
    std::io::copy(&mut source, &mut dest).map_err(|e| file_error(path, "write", e))
}

/// Preserve writeFile's directory requirements for Dropbox and Apps Script.
/// Callers using Bun.write go through save() to create any missing parents.
/// Stage privately so file creation honors the umask without exposing partial data.
pub(crate) fn save_in_existing_dir(path: &Path, mut source: impl std::io::Read) -> Result<u64> {
    save_with(path, |dest| std::io::copy(&mut source, dest))
}

fn save_with<T>(
    path: &Path,
    emit: impl FnOnce(&mut std::fs::File) -> std::io::Result<T>,
) -> Result<T> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let open = |e| file_error(path, "open", e);
    let write =
        |e| crate::services::body_disconnect(&e).unwrap_or_else(|| file_error(path, "write", e));
    let dir = paths::output_parent(path).map_err(open)?;
    let (_staging, mut tmp) = stage_media(dir).map_err(open)?;
    let n = emit(tmp.as_file_mut()).map_err(write)?;
    tmp.as_file().sync_all().map_err(write)?;
    let tmp = match tmp.persist_noclobber(path) {
        Ok(_) => return Ok(n),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => e.file,
        Err(e) => return Err(open(e.error)),
    };
    // Never open or chmod a path supplied by a sender. Carry over only
    // read/write bits from a regular file with the same owner and group.
    let old = path.symlink_metadata().map_err(open)?;
    let new = tmp.as_file().metadata().map_err(open)?;
    let mode = if old.is_file() && old.uid() == new.uid() && old.gid() == new.gid() {
        old.mode() & 0o666
    } else {
        new.mode() & 0o600
    };
    tmp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))
        .map_err(open)?;
    tmp.persist(path).map_err(|e| open(e.error))?;
    Ok(n)
}

fn csv(v: &Value) -> String {
    let s = match v {
        Value::Null => String::new(),
        _ => js_label(v),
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
    entries: Vec<Value>,
) -> Result<(PathBuf, PathBuf)> {
    use std::io::{BufWriter, Write};
    let jsonfile = paths::normalized(dir.join("manifest.json"));
    let csvfile = paths::normalized(dir.join("manifest.csv"));
    // Retain manifest order, including failed transfers. Only materialize
    // one encoded row at a time and publish each completed file privately.
    ensure_parent(&jsonfile)?;
    save_with(&jsonfile, |file| {
        let mut out = BufWriter::new(file);
        out.write_all(b"[")?;
        for (i, entry) in entries.iter().enumerate() {
            if i != 0 {
                out.write_all(b",")?;
            }
            for line in js_json(entry, true).lines() {
                write!(out, "\n  {line}")?;
            }
        }
        if !entries.is_empty() {
            out.write_all(b"\n")?;
        }
        out.write_all(b"]\n")?;
        out.flush()
    })?;
    // Bun writes JSON first, then converts every CSV cell to a string
    // before opening the CSV. Preserve the previous CSV if conversion fails.
    for entry in &entries {
        for key in columns {
            crate::cli::check_interpolation(&entry[*key])?;
        }
    }
    ensure_parent(&csvfile)?;
    save_with(&csvfile, |file| {
        let mut out = BufWriter::new(file);
        writeln!(out, "{}", columns.join(","))?;
        for entry in entries {
            for (i, key) in columns.iter().enumerate() {
                if i != 0 {
                    out.write_all(b",")?;
                }
                out.write_all(csv(&entry[*key]).as_bytes())?;
            }
            out.write_all(b"\n")?;
        }
        out.flush()
    })?;
    Ok((jsonfile, csvfile))
}

#[test]
fn media_staging_is_private_and_keeps_default_file_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let parent = tempfile::tempdir().unwrap();
    let direct = std::fs::File::create(parent.path().join("direct")).unwrap();
    let target = parent.path().join("published");
    {
        let (staging, file) = stage_media(parent.path()).unwrap();
        assert_eq!(
            staging.path().metadata().unwrap().permissions().mode() & 0o077,
            0
        );
        file.persist_noclobber(&target).unwrap();
    }
    assert_eq!(
        target.metadata().unwrap().permissions().mode() & 0o777,
        direct.metadata().unwrap().permissions().mode() & 0o777
    );
    assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 2);
}

#[test]
fn named_exports_respect_parent_and_permission_rules() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("nested/report");
    let mode = || target.metadata().unwrap().permissions().mode() & 0o777;
    let error = save_in_existing_dir(&target, &b"first"[..]).unwrap_err();
    assert!(error.message().starts_with("ENOENT:"));
    assert!(!target.parent().unwrap().exists());

    let reference = fs::File::create(dir.path().join("reference")).unwrap();
    save(&target, &b"first"[..]).unwrap();
    assert_eq!(
        mode(),
        reference.metadata().unwrap().permissions().mode() & 0o777
    );
    // A replacement may carry over sharing settings, never executable bits.
    for existing in [0o600, 0o640, 0o750] {
        fs::set_permissions(&target, fs::Permissions::from_mode(existing)).unwrap();
        save_in_existing_dir(&target, &b"next"[..]).unwrap();
        assert_eq!(mode(), existing & 0o666);
        assert_eq!(fs::read(&target).unwrap(), b"next");
    }
    assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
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
    for result in [
        save_in_existing_dir(&target, partial.chain(Interrupted)),
        Download::Named(target.clone()).write(partial.chain(Interrupted)),
        Download::Explicit(target.clone()).write(partial.chain(Interrupted)),
    ] {
        let failure = result.unwrap_err();
        assert!(failure.message().starts_with("ECONNRESET:"));
    }
    assert_eq!(std::fs::read(target).unwrap(), b"original");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
#[cfg(unix)]
fn downloaded_names_do_not_follow_local_links() {
    use std::{fs, os::unix::fs::symlink};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("original");
    let link = dir.path().join("report");
    fs::write(&file, "old").unwrap();
    symlink(&file, &link).unwrap();
    Download::Named(link.clone())
        .write(&b"attachment"[..])
        .unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"old");
    assert_eq!(fs::read(&link).unwrap(), b"attachment");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(link.metadata().unwrap().permissions().mode() & 0o077, 0);
    fs::remove_file(&link).unwrap();
    fs::hard_link(&file, &link).unwrap();
    Download::Explicit(link).write(&b"new"[..]).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"new");
}

#[test]
#[ignore = "uses the pinned Bun source in Docker"]
fn compare_bun_attachment_names() {
    let output = std::process::Command::new("bun")
        .arg("tests/attachment-names.ts")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<(Option<String>, String)> = serde_json::from_slice(&output.stdout).unwrap();
    let mut used = AttachmentNames::default();
    for (i, (base, name)) in events.into_iter().enumerate() {
        match base {
            Some(base) => assert_eq!(used.reserve(&base), name, "event {i}"),
            None => assert!(used.release(&name)),
        }
    }
}

#[test]
fn repeated_attachment_names() {
    let mut used = AttachmentNames::default();
    let start = std::time::Instant::now();
    for i in 1..=10000 {
        let name = used.reserve("2026-03-04_Team_report.pdf");
        if i > 1 {
            assert_eq!(name, format!("2026-03-04_Team_report ({i}).pdf"));
        }
    }
    eprintln!("10,000 repeated attachment names: {:?}", start.elapsed());
}

#[test]
fn malformed_csv_field_keeps_json_and_previous_csv() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("manifest.csv");
    std::fs::write(&csv, "previous\n").unwrap();
    let rows = vec![
        serde_json::json!({"name":"first", "type":"text/plain"}),
        serde_json::json!({"name":"second", "type":[{"toString":false}]}),
    ];
    let err = manifests(dir.path(), &["name", "type"], rows.clone()).unwrap_err();
    assert_eq!(err.message(), "No default value");
    let json = std::fs::read(dir.path().join("manifest.json")).unwrap();
    assert_eq!(serde_json::from_slice::<Vec<Value>>(&json).unwrap(), rows);
    assert_eq!(std::fs::read_to_string(csv).unwrap(), "previous\n");
}

#[test]
fn empty_manifests_and_failed_writes() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let (json, csv) = manifests(dir.path(), &["name", "size"], Vec::new()).unwrap();
    assert_eq!(std::fs::read_to_string(&json).unwrap(), "[]\n");
    assert_eq!(std::fs::read_to_string(csv).unwrap(), "name,size\n");
    let result: Result<()> = save_with(&json, |file| {
        file.write_all(b"[")?;
        Err(std::io::Error::other("interrupted manifest"))
    });
    assert!(result.is_err());
    assert_eq!(std::fs::read_to_string(json).unwrap(), "[]\n");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}
