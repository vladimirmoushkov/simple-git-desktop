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
