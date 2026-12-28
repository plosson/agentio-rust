//! Lexical path handling used by the Bun CLI's path.join and path.resolve.
//! Output files need not exist yet, so filesystem canonicalization is unsuitable.
use super::{Error, Result};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

/// Match Bun's os.homedir() when a service manager omits HOME.
/// Never interpret an unavailable account directory as the current directory.
pub(crate) fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|dir| !dir.as_os_str().is_empty())
}

/// Match mkdtemp: protect the directory from creation, including files
/// written by child processes under the caller's ordinary umask.
pub(crate) fn private_tempdir_in(parent: &Path, prefix: &str) -> io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .prefix(prefix)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
}

pub(crate) fn private_tempdir(prefix: &str) -> io::Result<tempfile::TempDir> {
    private_tempdir_in(&std::env::temp_dir(), prefix)
}

pub(crate) fn executable(path: &Path) -> bool {
    path.is_file() && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
}

/// Bun skips empty PATH components. Resolve explicit relative directories
/// in the caller's working directory before a child changes directory.
/// Preserve symlinks, dots and parent components in a script's $0.
pub(crate) fn on_path(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .filter_map(|dir| {
            let file = dir.join(name);
            if file.is_absolute() {
                Some(file)
            } else {
                Some(std::env::current_dir().ok()?.join(file))
            }
        })
        .find(|file| executable(file))
}

/// NamedTempFile writes beside the destination. Preserve the directory
/// requirement of a trailing slash before creating a temporary file.
pub(crate) fn output_parent(path: &Path) -> io::Result<&Path> {
    use io::ErrorKind;
    let dir = path.parent().ok_or(ErrorKind::IsADirectory)?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    if path.as_os_str().as_encoded_bytes().ends_with(b"/") {
        if !fs::metadata(dir)?.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        return Err(ErrorKind::IsADirectory.into());
    }
    Ok(dir)
}

pub(crate) fn spawn_error(command: &std::process::Command, err: io::Error) -> Error {
    file_error(Path::new(command.get_program()), "posix_spawn", err)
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
        StorageFull => "ENOSPC: no space left on device",
        ReadOnlyFilesystem => "EROFS: read-only file system",
        _ if err.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
            "ELOOP: too many symbolic links encountered"
        }
        _ => return Error("UNKNOWN_ERROR", err.to_string()),
    };
    // Bun reports descriptor operations without the path passed to open.
    let detail = if path.as_os_str().is_empty() || matches!(op, "read" | "write") {
        format!("{reason}, {op}")
    } else {
        format!("{reason}, {op} '{}'", path.display())
    };
    Error("UNKNOWN_ERROR", detail)
}

pub(crate) fn read_error(path: &Path, e: io::Error) -> Error {
    if e.kind() == io::ErrorKind::IsADirectory {
        Error(
            "UNKNOWN_ERROR",
            "EISDIR: illegal operation on a directory, read".into(),
        )
    } else {
        file_error(path, "open", e)
    }
}

pub(crate) fn input_bytes(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| read_error(path, e))
}

pub(crate) fn input_file(path: impl AsRef<Path>) -> Result<String> {
    let bytes = input_bytes(path.as_ref())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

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
