//! Path helpers shared by the engine (moved out of `process.rs`).

use std::path::{Path, PathBuf};

/// C#: `Path.GetFullPath` (lexical: separators and `..` normalised, no symbolic links resolved).
pub(crate) fn full_path(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = absolute.to_string_lossy();
    if cfg!(windows) {
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
        PathBuf::from(text.replace('/', "\\"))
    } else {
        absolute
    }
}

/// The path without the separators at its end. One that is not text keeps its bytes.
pub(crate) fn trim_separators(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(text) => PathBuf::from(text.trim_end_matches(['\\', '/'])),
        None => path.components().collect(),
    }
}

/// A path as Git holds it (bytes). `None` on Windows for one that is not UTF-8: no file there has such a name.
pub(crate) fn from_bytes(bytes: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(bytes).ok().map(PathBuf::from)
    }
}

/// The name of a file as Git holds it (bytes), as the disk gives it. `None` on Windows for one that is not UTF-16.
pub(crate) fn name_bytes(name: &std::ffi::OsStr) -> Option<Vec<u8>> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(name.as_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        name.to_str().map(|name| name.as_bytes().to_vec())
    }
}
