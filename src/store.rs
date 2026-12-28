use crate::{cli::*, crypto, vault};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{IsTerminal, Read, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

fn directory(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path)?;
    Ok(())
}
pub fn private(path: &Path, bytes: &[u8], new: bool) -> Result<()> {
    let dir = path.parent().ok_or_else(|| config("Invalid file path"))?;
    directory(dir)?;
    Ok(private_in_existing_dir(path, bytes, new)?)
}

/// Export targets are user-supplied files. Unlike internal store paths,
/// their parent directories must already exist.
pub(crate) fn private_in_existing_dir(path: &Path, bytes: &[u8], new: bool) -> std::io::Result<()> {
    let dir = paths::output_parent(path)?;
    let file = stage_private(tempfile::NamedTempFile::new_in(dir)?, bytes)?;
    if new {
        file.persist_noclobber(path)
    } else {
        file.persist(path)
    }
    .map_err(|e| e.error)?;
    Ok(())
}

fn stage_private(
    mut file: tempfile::NamedTempFile,
    bytes: &[u8],
) -> std::io::Result<tempfile::NamedTempFile> {
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

// A login writes beside the old token and replaces it only after sync.
// Keep both paths on rename failures, never the token itself.
pub(crate) fn save_login(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = paths::output_parent(path)?;
    directory(dir).map_err(|e| paths::file_error(dir, "mkdir", e))?;
    let file = tempfile::Builder::new()
        .prefix("token.tmp-")
        .rand_bytes(12)
        .tempfile_in(dir)
        .map_err(|e| paths::file_error(path, "open", e))?;
    let file = stage_private(file, bytes).map_err(|e| paths::file_error(path, "write", e))?;
    file.persist(path).map_err(|e| {
        let mut err = paths::file_error(e.file.path(), "rename", e.error);
        err.1.push_str(&format!(" -> '{}'", path.display()));
        err
    })?;
    Ok(())
}

fn validate_password(pw: &str) -> Result<()> {
    // Validate the trimmed character count, but keep the exact typed or
    // explicitly supplied passphrase for encryption and confirmation.
    let trimmed = pw.trim_matches(js_space);
    if trimmed.chars().count() < 16
        || trimmed
            .chars()
            .collect::<std::collections::HashSet<_>>()
            .len()
            < 6
    {
        return Err(invalid(
            "Passphrase must be at least 16 characters, with at least 6 different ones\nSuggestion: Four random words, such as \"tidy otter maple crane\", are long enough and easy to type",
        ));
    }
    Ok(())
}

fn ask_password(new: bool) -> Result<Zeroizing<String>> {
    let ask = |label: &str| -> Result<Zeroizing<String>> {
        setup::question(label, true).map(Zeroizing::new)
    };
    if !new {
        return ask("Vault passphrase: ");
    }
    let first = Zeroizing::new(validated_password(
        "Create a passphrase (min 16 chars): ",
        validate_password,
    )?);
    if first != ask("Confirm passphrase: ")? {
        return Err(invalid("Passphrases do not match"));
    }
    Ok(first)
}

fn password(a: &Args, new: bool) -> Result<Zeroizing<String>> {
    if a.get("passphrase").is_some_and(|s| !s.is_empty()) && a.has("passphrase-stdin") {
        return Err(invalid(
            "--passphrase and --passphrase-stdin are mutually exclusive",
        ));
    }
    let pw = Zeroizing::new(if a.has("passphrase-stdin") {
        let mut input = Zeroizing::new(Vec::new());
        if !std::io::stdin().is_terminal() {
            std::io::stdin().read_to_end(&mut input)?;
        }
        let line = Zeroizing::new(String::from_utf8_lossy(&input).into_owned());
        line.trim_matches(js_space).into()
    } else {
        if let Some(value) = a
            .get("passphrase")
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| {
                env::var("AGENTIO_PASSPHRASE")
                    .ok()
                    .filter(|s| !s.is_empty())
            })
        {
            value
        } else if std::io::stdin().is_terminal() {
            return ask_password(new);
        } else {
            return Err(invalid(
                "A passphrase is required and no terminal is available to prompt\nSuggestion: Use --passphrase-stdin, --passphrase <value>, or set AGENTIO_PASSPHRASE",
            ));
        }
    });
    if pw.is_empty() {
        return Err(invalid(
            "No passphrase received on stdin\nSuggestion: Pipe it in, e.g. printf %s \"$PW\" | agentio vault set <path> --passphrase-stdin",
        ));
    }
    if new {
        validate_password(&pw)?;
    }
    Ok(pw)
}
fn decode(s: &str, pw: &str, stored: bool) -> Result<Value> {
    let corrupt = |msg: &str| {
        Error(
            "VAULT_CORRUPT",
            format!("{msg}\nSuggestion: Restore from backup or run: agentio vault reset"),
        )
    };
    let plain = crypto::open(s.trim_matches(js_space), pw).map_err(|err| match err {
        crypto::OpenError::Malformed => corrupt("Vault file is malformed"),
        crypto::OpenError::Authentication => {
            let hint = if stored {
                "If you changed the passphrase elsewhere, run: agentio vault set <path>"
            } else {
                "Check the passphrase you supplied (AGENTIO_PASSPHRASE or the one you entered)"
            };
            Error(
                "AUTH_FAILED",
                format!("Wrong passphrase for vault\nSuggestion: {hint}"),
            )
        }
    })?;
    let v: Value =
        parse_bounded(&plain).map_err(|_| corrupt("Vault contents are not valid JSON"))?;
    if !vault::supported_version(&v) {
        let version = vault::version_label(&v);
        return Err(Error(
            "VAULT_CORRUPT",
            format!(
                "Unsupported vault version: {version}\nSuggestion: Upgrade agentio, or restore from backup"
            ),
        ));
    }
    if !v["config"]["profiles"].is_object() || !v["credentials"].is_object() {
        return Err(corrupt("Invalid vault structure"));
    }
    Ok(v)
}

fn writer_file(home: &Path) -> Result<fs::File> {
    // Reading another fixture must not create a directory or rust.lock
    // beside it. Serialize those readers on the existing directory instead.
    if paths::test_writable(&home.join("rust.lock"), "vault lock").is_err() {
        let lock = fs::File::open(home).or_else(|_| tempfile::tempfile())?;
        return Ok(lock);
    }
    directory(home)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("rust.lock"))?;
    Ok(lock)
}

pub(crate) fn try_writer_lock(home: &Path) -> Result<Option<fs::File>> {
    let lock = writer_file(home)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(err)) => Err(err.into()),
    }
}

pub(crate) fn writer_lock(home: &Path) -> Result<fs::File> {
    let lock = writer_file(home)?;
    lock.lock()?;
    Ok(lock)
}

fn remove_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

pub(crate) fn selected_path(home: &Path) -> Result<Option<String>> {
    match vault::read_pointer(home) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(paths::read_error(&home.join("vault.path"), e)),
    }
}

fn remember(home: &Path, pw: &str) {
    if let Err(Error(_, message)) = crate::passphrase::save(home, Some(pw)) {
        eprintln!("Warning: could not store passphrase: {message}");
        eprintln!("Set AGENTIO_PASSPHRASE in your environment for future commands.");
    }
}

fn select_path(home: &Path, path: &Path, pw: &str) -> Result<()> {
    let pointer = home.join("vault.path");
    paths::test_writable(&pointer, "vault pointer")?;
    private(&pointer, format!("{}\n", path.display()).as_bytes(), false)?;
    remember(home, pw);
    Ok(())
}

// Selection verifies the password and JSON only. A newer vault may be
// selected, but normal reads and all writes must still go through decode.
pub(crate) fn select_vault(home: &Path, a: &Args) -> Result<()> {
    let mut path = vault::resolve_path(a.arg(0)?)?;
    if path.is_dir() {
        path.push("agentio.vault");
    }
    if !path.is_file() && !path.is_dir() {
        return Err(Error(
            "NOT_FOUND",
            format!(
                "No vault file at {}\nSuggestion: Run `agentio vault init` to create a new vault, or check the path",
                path.display()
            ),
        ));
    }
    // Snapshot before prompting for the concurrency check, but verify the
    // requested file before reporting errors reading the old selection.
    let previous = selected_path(home);
    let pw = password(a, false)?;
    let _lock = writer_lock(home)?;
    vault::check_destination(home, &path, None)?;
    let encoded = paths::input_file(&path)?;
    let data: Value = crypto::decrypt(encoded.trim_matches(js_space), &pw)
        .and_then(|plain| parse_bounded(&plain).ok())
        .ok_or_else(|| Error("AUTH_FAILED", format!("Could not decrypt {}\nSuggestion: Wrong passphrase, or the file is not an agentio vault",path.display())))?;
    let previous = previous?;
    if selected_path(home)? != previous {
        return Err(config("Vault changed while waiting for input"));
    }
    select_path(home, &path, &pw)?;
    if previous.as_deref().map(std::ffi::OsStr::new) == Some(path.as_os_str()) {
        println!("Vault unchanged: {}", path.display());
    } else {
        println!("Vault set to {}", path.display());
        if let Some(prev) = previous.filter(|s| !s.is_empty()) {
            println!("Previous: {prev} (left on disk)");
        }
    }
    println!("{} profile(s) available", vault::profile_count(&data));
    Ok(())
}

pub fn reset(home: &Path, expected: Option<&str>) -> Result<()> {
    let _lock = writer_lock(home)?;
    let current = selected_path(home)?;
    if current.as_deref().filter(|s| !s.is_empty()) != expected {
        return Err(config("Vault changed while waiting for confirmation"));
    }
    // Preflight the complete reset before unlinking the first file. Preserve
    // the usual deletion order so the pointer stays until the vault is gone.
    let backups = ["config.json.bak", "tokens.enc.bak"].map(|name| home.join(name));
    for backup in &backups {
        if backup.exists() {
            paths::test_writable(backup, "legacy backup")?;
        }
    }
    let mut files = Vec::new();
    if let Some(path) = expected.map(Path::new) {
        for name in ["usage.db", "usage.db-wal", "usage.db-shm"] {
            let file = path.with_file_name(name);
            if file.exists() {
                paths::test_writable(&file, "usage store")?;
            }
            files.push(file);
        }
        paths::test_writable(path, "vault")?;
        files.push(path.to_owned());
    }
    let keys = home.join("passkeys.json");
    paths::test_writable(&keys, "passkey store")?;
    let pointer = home.join("vault.path");
    paths::test_writable(&pointer, "vault pointer")?;
    crate::passphrase::check_writable(home)?;
    files.push(keys);
    files.extend(backups);
    files.push(pointer);
    for file in files {
        remove_file(&file)?;
    }
    crate::passphrase::save(home, None)
}

pub struct Store {
    pub home: PathBuf,
    pub path: PathBuf,
    pub data: Value,
    pw: Zeroizing<String>,
    lock: Option<fs::File>,
    // Track the serialized order without retaining a second plaintext vault.
    persisted: Option<[u8; 32]>,
    encrypted: Option<[u8; 32]>,
}
/// A report can retain a read snapshot without keeping the vault writer
/// lock. Reopen for mutations so unrelated changes are always preserved.
pub(crate) struct Snapshot {
    persisted: Option<[u8; 32]>,
    encrypted: Option<[u8; 32]>,
    home: PathBuf,
    pub(crate) path: PathBuf,
    pw: Zeroizing<String>,
    pub data: Value,
}
impl Snapshot {
    /// A check can take long enough for another writer to replace the
    /// credentials for a later row. Only decrypt again if the file changed.
    pub(crate) fn updated(&self) -> Result<Option<Self>> {
        let pointer = vault::read_pointer(&self.home)?;
        if Path::new(&pointer).as_os_str() != self.path.as_os_str() {
            return Err(config("Vault changed during profile check"));
        }
        if self.encrypted.is_some_and(|digest| {
            fs::read(&self.path)
                .is_ok_and(|bytes| <[u8; 32]>::from(Sha256::digest(bytes)) == digest)
        }) {
            return Ok(None);
        }
        Ok(Some(self.reopen()?.detach()))
    }

    pub fn reopen(&self) -> Result<Store> {
        self.reopen_checked("Vault changed during profile check")
    }
    pub(crate) fn reopen_checked(&self, changed: &str) -> Result<Store> {
        let current = Store::reopen(
            &self.home,
            &self.path,
            &self.pw,
            &self.data,
            self.persisted,
            self.encrypted,
        )?;
        if current.path.as_os_str() != self.path.as_os_str() {
            return Err(config(changed));
        }
        Ok(current)
    }
}
impl Store {
    // A status report can reopen the same vault twice per profile. Under
    // the writer lock, reuse only the exact encrypted file we authenticated
    // and only if the caller has no uncommitted changes.
    fn reopen(
        home: &Path,
        path: &Path,
        pw: &str,
        data: &Value,
        persisted: Option<[u8; 32]>,
        encrypted: Option<[u8; 32]>,
    ) -> Result<Self> {
        if let (Some(plain), Some(cipher)) = (persisted, encrypted) {
            let lock = writer_lock(home)?;
            if vault::read_pointer(home)
                .is_ok_and(|s| Path::new(&s).as_os_str() == path.as_os_str())
                && fs::read(path)
                    .is_ok_and(|bytes| <[u8; 32]>::from(Sha256::digest(bytes)) == cipher)
                && Self::digest(data) == plain
            {
                return Ok(Self {
                    home: home.to_owned(),
                    path: path.to_owned(),
                    pw: Zeroizing::new(pw.to_owned()),
                    data: data.clone(),
                    lock: Some(lock),
                    persisted,
                    encrypted,
                });
            }
        }
        Self::open_with(home.to_owned(), &Args::default(), Some(pw))
    }
    fn digest(data: &Value) -> [u8; 32] {
        Sha256::digest(vault_json(data).as_bytes()).into()
    }
    pub(crate) fn detach(self) -> Snapshot {
        Snapshot {
            persisted: self.persisted,
            encrypted: self.encrypted,
            home: self.home,
            path: self.path,
            pw: self.pw,
            data: self.data,
        }
    }
    pub fn open(home: PathBuf, a: &Args) -> Result<Self> {
        Self::open_with(home, a, None)
    }
    pub fn open_with(home: PathBuf, a: &Args, resident: Option<&str>) -> Result<Self> {
        let incoming = (a.path == ["vault", "import"])
            .then(|| vault::incoming(a))
            .transpose()?;
        let lock = writer_lock(&home)?;
        Self::open_locked(home, a, resident, incoming, lock)
    }

    /// Writers atomically replace the file. A read-only reload sees either
    /// complete version and need not wait for the next writer to finish.
    pub(crate) fn read_snapshot(home: &Path, path: &Path, password: &str) -> Result<Value> {
        if !path.is_file() {
            return Err(config("Invalid vault path"));
        }
        let bytes = fs::read(path)?;
        let data = decode(&String::from_utf8_lossy(&bytes), password, false)?;
        if Path::new(&vault::read_pointer(home)?).as_os_str() != path.as_os_str() {
            return Err(Error("VAULT_LOCKED", "Vault changed during request".into()));
        }
        Ok(data)
    }

    /// The daemon must keep serving other requests while a CLI owns the lock.
    pub(crate) fn try_open(home: &Path, password: &str) -> Result<Option<Self>> {
        let Some(lock) = try_writer_lock(home)? else {
            return Ok(None);
        };
        Self::open_locked(
            home.to_owned(),
            &Args::default(),
            Some(password),
            None,
            lock,
        )
        .map(Some)
    }

    fn open_locked(
        home: PathBuf,
        a: &Args,
        resident: Option<&str>,
        incoming: Option<Value>,
        lock: fs::File,
    ) -> Result<Self> {
        let pointer = home.join("vault.path");
        let action = a.path.join(" ");
        let previous = selected_path(&home)?;
        let selected = previous.as_deref().map(Path::new);
        let create = action == "vault init"
            || (action == "vault import" && selected.is_none_or(|p| !p.exists()));
        if let Some(value) = &incoming {
            vault::validate_import(value, !create && a.has("merge"))?;
        }
        if !create && previous.is_none() {
            if action.starts_with("vault ") || action.ends_with(" update") {
                return Err(Error("VAULT_NOT_CONFIGURED","agentio is not configured yet\nSuggestion: Run `agentio vault init` to create one, or `agentio vault set <path>` to use an existing vault.".into()));
            }
            return Err(Error(
                "VAULT_NOT_CONFIGURED",
                "No vault configured\nSuggestion: Run: agentio vault init".into(),
            ));
        }
        if create && selected.is_some_and(Path::exists) {
            return Err(config(format!(
                "A vault is already configured at {}\nSuggestion: Use `agentio vault set` to switch, `vault passphrase` to change it, or `vault reset` to wipe it",
                selected.unwrap().display()
            )));
        }
        // A terminal or a pipe can wait indefinitely. While reading it, let
        // other writers proceed, then check the selected vault again.
        let lock = if create {
            drop(lock);
            None
        } else {
            Some(lock)
        };
        let mut path = if create {
            let default = home.join("vault.enc");
            if let Some(path) = a.get("path") {
                PathBuf::from(path)
            } else if action == "vault init" && std::io::stdin().is_terminal() {
                PathBuf::from(input_default(
                    "Vault file location: ",
                    &default.to_string_lossy(),
                    |s| {
                        if Path::new(s).is_absolute() {
                            Ok(())
                        } else {
                            Err(invalid("Path must be absolute"))
                        }
                    },
                )?)
            } else {
                default
            }
        } else {
            selected.unwrap().to_owned()
        };
        let supplied = if create {
            Some(password(a, true)?)
        } else {
            None
        };
        if create && !path.is_absolute() {
            return Err(invalid(
                "Vault path must be absolute\nSuggestion: Use a path like /Users/you/agentio.vault",
            ));
        }
        // Directory arguments are expanded when selecting or creating a
        // vault. A stored pointer is already the final filename.
        if create && (path.is_dir() || path.as_os_str().as_encoded_bytes().ends_with(b"/")) {
            path = paths::normalized(path.join("agentio.vault"));
            println!("Path is a directory; using {}", path.display());
        }
        if !create && !path.is_file() && !path.is_dir() {
            return Err(config(format!(
                "Vault file missing at {}\nSuggestion: Run `agentio vault set <path>` to point at an existing vault, or `agentio vault init` to create one",
                path.display()
            )));
        }
        let pw = if let Some(value) = supplied {
            value
        } else {
            resident
                .map(|s| Zeroizing::new(s.to_owned()))
                .or_else(|| vault::stored_password(&home))
                .ok_or_else(|| {
                    Error(
                        "VAULT_LOCKED",
                        "Vault is locked — passphrase not found\nSuggestion: Run `agentio vault set <path>` to re-store the passphrase, or set the AGENTIO_PASSPHRASE env var.".into(),
                    )
                })?
        };
        let lock = match lock {
            Some(lock) => lock,
            None => {
                let lock = writer_lock(&home)?;
                if selected_path(&home)? != previous
                    || (create && selected.is_some_and(Path::exists))
                {
                    return Err(config("Vault changed while waiting for input"));
                }
                lock
            }
        };
        if create {
            vault::check_destination(&home, &path, None)?;
        }
        let mut encrypted = None;
        let mut migrated = None;
        let mut data = if action == "vault init"
            && !a.has("no-migrate")
            && home.join("config.json").try_exists()?
        {
            let (contents, recovered) = crate::migration::read(&home)?;
            migrated = Some(recovered);
            contents
        } else if create {
            json!({"version":1,"config":{"profiles":{}},"credentials":{}})
        } else {
            let stored =
                resident.is_none() && !env::var("AGENTIO_PASSPHRASE").is_ok_and(|s| !s.is_empty());
            let bytes = paths::input_bytes(&path)?;
            encrypted = Some(Sha256::digest(&bytes).into());
            match decode(&String::from_utf8_lossy(&bytes), &pw, stored) {
                Err(err @ Error("AUTH_FAILED", _)) if stored => {
                    crate::passphrase::save(&home, None)?;
                    return Err(err);
                }
                result => result?,
            }
        };
        let persisted = if create {
            None
        } else {
            Some(Self::digest(&data))
        };
        let importing = incoming.is_some();
        if let Some(mut incoming) = incoming {
            if create {
                data["config"] = incoming["config"].take();
                data["credentials"] = incoming["credentials"].take();
            } else if a.has("merge") {
                vault::merge(&mut data, incoming)?;
            } else {
                data["config"]["profiles"] = incoming["config"]["profiles"].take();
                data["credentials"] = incoming["credentials"].take();
                crate::keys::prune(&mut data["config"])?;
            }
        }
        let mut store = Self {
            home,
            path,
            data,
            pw,
            lock: Some(lock),
            encrypted,
            persisted,
        };
        if create {
            paths::test_writable(&store.home.join("passkeys.json"), "passkey store")?;
            paths::test_writable(&pointer, "vault pointer")?;
            paths::test_writable(&store.path, "vault")?;
            // Passkeys are bound to a path. Reusing the path must not carry a
            // previous vault's unlock material into the replacement.
            if !store.path.exists() {
                remove_file(&store.home.join("passkeys.json"))?;
            }
        }
        if create || importing {
            // A transfer can open both the backup and the destination in one
            // invocation. Start a fresh salt for the imported vault.
            crypto::clear_vault_key();
            store.write(create)?;
        }
        if create {
            select_path(&store.home, &store.path, &store.pw)?;
            println!("Vault created at {}", store.path.display());
            if action == "vault init" {
                if let Some(recovered) = migrated {
                    crate::migration::archive(&store.home, recovered)?;
                }
                if !store.data["config"]["profiles"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .any(|(_, v)| v.as_array().is_some_and(|p| !p.is_empty()))
                {
                    println!(
                        "\nNext: configure a service. Examples:\n  agentio gmail profile add\n  agentio slack profile add\nRun `agentio --help` to see all available services."
                    );
                }
            }
        }
        if action == "vault import" {
            println!(
                "Configuration {} successfully",
                if !create && a.has("merge") {
                    "merged"
                } else {
                    "imported"
                }
            );
        }
        if action == "vault passphrase" {
            let (current, next) = store.with_input(&Args::default(), || password(a, true))?;
            store = current;
            store.pw = next;
            store.persisted = None; // Re-encrypt even when the contents are unchanged.
            store.save()?;
            remember(&store.home, &store.pw);
            println!("Passphrase changed");
        }
        Ok(store)
    }
    /// Release the writer lock around network calls or blocking input. On
    /// return, use only a freshly locked copy of the originally selected vault.
    pub(crate) fn outside_lock<T>(&mut self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        self.release();
        let value = work()?;
        let current = Self::reopen(
            &self.home,
            &self.path,
            &self.pw,
            &self.data,
            self.persisted,
            self.encrypted,
        )?;
        if current.path.as_os_str() != self.path.as_os_str() {
            return Err(config("Vault changed during operation"));
        }
        *self = current;
        Ok(value)
    }

    /// Final handoff to a service that will perform no more vault writes.
    pub(crate) fn release(&mut self) {
        self.lock.take();
    }

    /// Extend a committed edit through device cleanup without sharing
    /// the passphrase or decrypted snapshot with the cleanup worker.
    pub(crate) fn take_writer(&mut self) -> Result<fs::File> {
        self.lock
            .take()
            .ok_or_else(|| config("Missing vault writer"))
    }

    fn write(&mut self, new: bool) -> Result<()> {
        if self.lock.is_none() {
            return Err(config("Cannot write an unlocked vault snapshot"));
        }
        let encoded = vault_json(&self.data);
        let plain = encoded.as_bytes();
        // A grant can fit the request limit but exceed the reader's depth
        // once nested under credentials/service/profile. Never commit it.
        if !json_depth_ok(plain) {
            return Err(invalid("Vault JSON exceeds the nesting limit"));
        }
        let digest: [u8; 32] = Sha256::digest(plain).into();
        if self.persisted == Some(digest) {
            return Ok(());
        }
        paths::test_writable(&self.path, "vault")?;
        let encrypted = crypto::encrypt(plain, &self.pw);
        private(&self.path, encrypted.as_bytes(), new)?;
        self.encrypted = Some(Sha256::digest(encrypted.as_bytes()).into());
        self.persisted = Some(digest);
        Ok(())
    }
    /// Release the writer lock for interactive input, then reread the vault
    /// so the following mutation cannot overwrite another client's changes.
    pub fn with_input<T>(self, a: &Args, read: impl FnOnce() -> Result<T>) -> Result<(Self, T)> {
        let Self {
            home,
            path,
            pw,
            lock,
            data,
            ..
        } = self;
        drop(data);
        drop(lock);
        let input = read()?;
        let current = Self::open_with(home, a, Some(&pw))?;
        if current.path.as_os_str() != path.as_os_str() {
            return Err(config("Vault changed while waiting for input"));
        }
        Ok((current, input))
    }
    pub fn snapshot(self) -> Value {
        self.data
    }
    pub fn save(&mut self) -> Result<()> {
        self.write(false)
    }
}
#[test]
fn snapshot_rechecks_disk_and_discards_unsaved_edits() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let path = home.join("vault.enc");
    let pw = "disposable snapshot fixture";
    let data = json!({"version":1,"config":{"profiles":{}},"credentials":{}});
    fs::write(home.join("vault.path"), path.to_str().unwrap()).unwrap();
    fs::write(&path, crypto::encrypt(data.to_string().as_bytes(), pw)).unwrap();
    let snapshot = Store::open_with(home.to_owned(), &Args::default(), Some(pw))
        .unwrap()
        .detach();
    let mut store = snapshot.reopen().unwrap();
    store.data["config"]["profiles"]["notes"] = json!(["unsaved"]);
    store.outside_lock(|| Ok(())).unwrap();
    assert_eq!(store.data, data);
    store.data["config"]["profiles"]["notes"] = json!([{"name":"saved"}]);
    store.save().unwrap();
    drop(store);
    assert_eq!(
        snapshot.reopen().unwrap().data["config"]["profiles"]["notes"][0]["name"],
        "saved"
    );
    fs::write(&path, b"broken").unwrap();
    assert!(snapshot.reopen().is_err());
}
