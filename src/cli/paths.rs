//! Lexical path handling used by the Bun CLI's path.join and path.resolve.
//! Output files need not exist yet, so filesystem canonicalization is unsuitable.
use std::path::{Component, Path, PathBuf};

pub(crate) fn normalized(path: impl AsRef<Path>) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.as_ref().components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir if result.file_name().is_some() => {
                result.pop();
            }
            Component::ParentDir if result.has_root() => (),
            c => result.push(c.as_os_str()),
        }
    }
    result
}

pub(crate) fn resolve(file: impl AsRef<Path>) -> super::Result<PathBuf> {
    Ok(normalized(std::env::current_dir()?.join(file)))
}

#[test]
fn destinations() {
    for (input, expected) in [
        ("./foo/../report", "report"),
        ("../../foo/../report", "../../report"),
        ("/foo/../../../report", "/report"),
    ] {
        assert_eq!(normalized(input), Path::new(expected));
    }
}

/// Test-mode configuration writes belong under the process temporary directory.
/// Check path components, not string prefixes. Also reject an existing symlink
/// that would redirect the write out of the temporary tree.
pub(crate) fn test_writable(path: &Path, what: &str) -> super::Result<()> {
    if std::env::var("NODE_ENV").as_deref() != Ok("test") {
        return Ok(());
    }
    let root = resolve(std::env::temp_dir())?;
    let target = resolve(path)?;
    let refused = || {
        super::Error(
            "UNKNOWN_ERROR",
            format!(
                "Refusing to write a {what} outside {} during tests: {}",
                root.display(),
                path.display()
            ),
        )
    };
    let relative = target.strip_prefix(&root).map_err(|_| refused())?;
    if relative.as_os_str().as_encoded_bytes().starts_with(b"..") {
        return Err(refused());
    }
    let canonical_root = root.canonicalize().map_err(|_| refused())?;
    for ancestor in path.ancestors() {
        match ancestor.symlink_metadata() {
            Ok(_) => {
                if !ancestor
                    .canonicalize()
                    .is_ok_and(|p| p.starts_with(&canonical_root))
                {
                    return Err(refused());
                }
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err(refused()),
        }
    }
    Ok(())
}
