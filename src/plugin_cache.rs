//! Disposable, account-scoped plugin data shared with the Bun client.
use crate::cli::{Result, config, json_depth_ok, parse_bounded};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub fn path(home: &Path, plugin: &str, scope: &str, name: &str) -> Result<PathBuf> {
    for (label, segment) in [("plugin id", plugin), ("name", name)] {
        if !segment
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            || !segment
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        {
            return Err(config(format!("Invalid plugin cache {label}: {segment}")));
        }
    }
    let digest = format!("{:x}", Sha256::digest(scope.as_bytes()));
    Ok(home
        .join("cache")
        .join(plugin)
        .join(&digest[..24])
        .join(format!("{name}.json")))
}

pub fn read(path: &Path) -> Option<Value> {
    parse_bounded(&fs::read(path).ok()?).ok()
}

pub fn write(path: &Path, value: &Value) -> Result<()> {
    crate::cli::paths::test_writable(path, "plugin cache")?;
    let dir = path
        .parent()
        .ok_or_else(|| config("Invalid plugin cache path"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    // Repair permissions even when an older installation created the directory.
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(config("Invalid plugin cache directory"));
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    // Wrapping a provider response in a history or directory entry can
    // add depth. Never replace a readable cache with one we cannot reload.
    let bytes = value.to_string();
    if !json_depth_ok(bytes.as_bytes()) {
        return Err(config("Plugin cache exceeds the JSON nesting limit"));
    }
    crate::store::private(path, bytes.as_bytes(), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oversized_history_preserves_the_previous_cache() {
        let home = tempfile::tempdir().unwrap();
        let file = path(home.path(), "higgsfield", "demo", "requests").unwrap();
        let mut history = Value::Null;
        for _ in 0..512 {
            history = Value::Array(vec![history]);
        }
        write(&file, &history).unwrap();
        let wrapped = Value::Array(vec![history]);
        assert!(write(&file, &wrapped).is_err());
        assert_eq!(read(&file).unwrap(), wrapped[0]);
    }

    #[test]
    fn cache_paths_are_scoped_and_confined() {
        let home = Path::new("/test");
        for bad in ["", "..", ".test", "a/b", "a\\b", "a:b", "é", "a\n"] {
            assert!(path(home, bad, "one", "dir").is_err());
            assert!(path(home, "demo", "one", bad).is_err());
        }
        let one = path(home, "demo", "one", "a-B_3.4").unwrap();
        assert_eq!(
            one,
            home.join("cache/demo/7692c3ad3540bb803c020b3a/a-B_3.4.json")
        );
        assert_ne!(one, path(home, "demo", "two", "a-B_3.4").unwrap());
    }
}
