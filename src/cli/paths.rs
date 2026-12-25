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
