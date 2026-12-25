use crate::{cli::*, crypto, vault};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{IsTerminal, Read, Write},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

fn directory(path: &Path) -> Result<()> {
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
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    if new {
        file.persist_noclobber(path)
    } else {
        file.persist(path)
    }
    .map_err(|e| e.error)?;
    Ok(())
}
fn password(a: &Args, new: bool) -> Result<Zeroizing<String>> {
    if a.has("passphrase") && a.has("passphrase-stdin") {
        return Err(invalid(
            "--passphrase and --passphrase-stdin are mutually exclusive",
        ));
    }
    let pw = Zeroizing::new(if a.has("passphrase-stdin") {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s.trim().into()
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
            let first = rpassword::prompt_password(if new {
                "Create a passphrase (min 16 chars): "
            } else {
                "Vault passphrase: "
            })?;
            if new && first != rpassword::prompt_password("Confirm passphrase: ")? {
                return Err(invalid("Passphrases do not match"));
            }
            first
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
    if new
        && (pw.trim().chars().count() < 16
            || pw
                .trim()
                .chars()
                .collect::<std::collections::HashSet<_>>()
                .len()
                < 6)
    {
        return Err(invalid(
            "Passphrase must be at least 16 characters, with at least 6 different ones\nSuggestion: Four random words, such as \"tidy otter maple crane\", are long enough and easy to type",
        ));
    }
    Ok(pw)
}
fn decode(s: &str, pw: &str) -> Result<Value> {
    let plain = crypto::decrypt(s.trim(), pw)
        .ok_or_else(|| Error("AUTH_FAILED", "Wrong passphrase or invalid vault".into()))?;
    let v: Value = serde_json::from_slice(&plain)
        .map_err(|_| Error("VAULT_CORRUPT", "Vault contents are not valid JSON".into()))?;
    if v["version"] != 1 || !v["config"]["profiles"].is_object() || !v["credentials"].is_object() {
        return Err(Error(
            "VAULT_CORRUPT",
            "Invalid vault structure or version".into(),
        ));
    }
    Ok(v)
}
pub struct Store {
    pub home: PathBuf,
    pub path: PathBuf,
    pub data: Value,
    pw: Zeroizing<String>,
    _lock: fs::File,
}
impl Store {
    pub fn open(home: PathBuf, a: &Args) -> Result<Self> {
        Self::open_with(home, a, None)
    }
    pub fn open_with(home: PathBuf, a: &Args, resident: Option<&str>) -> Result<Self> {
        let pointer = home.join("vault.path");
        let action = a.path.join(" ");
        let incoming = (action == "vault import")
            .then(|| vault::incoming(a))
            .transpose()?;
        let previous = match fs::read_to_string(&pointer) {
            Ok(s) => Some(PathBuf::from(s.trim())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let create = action == "vault init"
            || (action == "vault import" && previous.as_ref().is_none_or(|p| !p.exists()));
        let set = action == "vault set";
        if !create && !set && previous.is_none() {
            return Err(Error(
                "VAULT_NOT_CONFIGURED",
                "No vault configured\nSuggestion: Run: agentio vault init".into(),
            ));
        }
        if create && previous.as_ref().is_some_and(|p| p.exists()) {
            return Err(config("A vault is already configured"));
        }
        let mut path = if set {
            env::current_dir()?.join(a.arg(0)?)
        } else if create {
            let default = home.join("vault.enc");
            if let Some(path) = a.get("path") {
                PathBuf::from(path)
            } else if action == "vault init" && std::io::stdin().is_terminal() {
                let chosen = prompt(
                    &format!("Vault file location [{}]", default.display()),
                    false,
                )?;
                if chosen.is_empty() {
                    default
                } else {
                    PathBuf::from(chosen)
                }
            } else {
                default
            }
        } else {
            previous.clone().unwrap()
        };
        if !path.is_absolute() {
            return Err(invalid("Vault path must be absolute"));
        }
        if path.is_dir() || path.as_os_str().to_string_lossy().ends_with('/') {
            path.push("agentio.vault");
            if create {
                println!("Path is a directory; using {}", path.display());
            }
        }
        if !create && !path.is_file() {
            return Err(config(format!("Vault file missing at {}", path.display())));
        }
        directory(&home)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(home.join("rust.lock"))?;
        lock.lock()?;
        let pw = if create || set {
            password(a, create)?
        } else {
            resident
                .map(|s| Zeroizing::new(s.to_owned()))
                .or_else(|| vault::stored_password(&home))
                .ok_or_else(|| {
                    Error(
                        "VAULT_LOCKED",
                        "Vault is locked — passphrase not found".into(),
                    )
                })?
        };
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
            decode(&fs::read_to_string(&path)?, &pw)?
        };
        if let Some(incoming) = incoming {
            if a.has("merge") && !create {
                for (id, entries) in incoming["config"]["profiles"].as_object().unwrap() {
                    let dst = data["config"]["profiles"]
                        .as_object_mut()
                        .unwrap()
                        .entry(id)
                        .or_insert(json!([]))
                        .as_array_mut()
                        .ok_or_else(|| config("Malformed profiles"))?;
                    for e in entries
                        .as_array()
                        .ok_or_else(|| config("Malformed export"))?
                    {
                        if !dst.iter().any(|p| vault::name(p) == vault::name(e)) {
                            dst.push(e.clone());
                        }
                    }
                }
                for (id, creds) in incoming["credentials"].as_object().unwrap() {
                    for (p, c) in creds
                        .as_object()
                        .ok_or_else(|| config("Malformed credentials"))?
                    {
                        if data["credentials"][id][p].is_null() {
                            data["credentials"][id][p] = c.clone();
                        }
                    }
                }
            } else {
                data["config"]["profiles"] = incoming["config"]["profiles"].clone();
                data["credentials"] = incoming["credentials"].clone();
                prune(&mut data);
            }
        }
        let mut store = Self {
            home,
            path,
            data,
            pw,
            _lock: lock,
        };
        if create || action == "vault import" {
            store.write(create)?;
        }
        if create || set {
            private(
                &pointer,
                format!("{}\n", store.path.display()).as_bytes(),
                false,
            )?;
            store.remember()?;
            if set {
                println!("Vault set to {}", store.path.display());
            } else if action == "vault init" {
                println!("Vault created at {}", store.path.display());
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
            store.pw = password(a, true)?;
            store.save()?;
            store.remember()?;
            println!("Passphrase changed");
        }
        Ok(store)
    }
    fn remember(&self) -> Result<()> {
        crate::passphrase::save(&self.home, Some(&self.pw))
    }
    fn write(&self, new: bool) -> Result<()> {
        let plain = Zeroizing::new(
            serde_json::to_vec(&self.data).map_err(|_| config("Unable to serialize vault"))?,
        );
        private(
            &self.path,
            crypto::encrypt(&plain, &self.pw).as_bytes(),
            new,
        )
    }
    /// Release the writer lock for interactive input, then reread the vault
    /// so the following mutation cannot overwrite another client's changes.
    pub fn with_input<T>(self, a: &Args, read: impl FnOnce() -> Result<T>) -> Result<(Self, T)> {
        let Self {
            home,
            path,
            pw,
            _lock,
            data,
        } = self;
        drop(data);
        drop(_lock);
        let input = read()?;
        let current = Self::open_with(home, a, Some(&pw))?;
        if current.path != path {
            return Err(config("Vault changed while waiting for input"));
        }
        Ok((current, input))
    }
    pub fn save(&self) -> Result<()> {
        self.write(false)
    }
}
pub fn prune(data: &mut Value) {
    let mut names = std::collections::HashSet::new();
    if let Some(profiles) = data["config"]["profiles"].as_object() {
        for (svc, list) in profiles {
            for p in list
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(vault::name)
            {
                names.insert(format!("{svc}/{p}"));
            }
        }
    }
    for key in data["config"]["apiKeys"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        if let Some(scope) = key["allowedProfiles"].as_array_mut() {
            scope.retain(|v| v.as_str().is_some_and(|s| names.contains(s)));
        }
    }
}
