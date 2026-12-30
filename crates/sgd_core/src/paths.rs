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

/// A path in a message, written as this system writes it. libgit2 puts a name behind the folder it was given with a `/`, also
/// on Windows: `C:\Program Files\Git\etc/gitconfig`.
pub(crate) fn as_the_system_writes(path: &str) -> String {
    written_for(cfg!(windows), path)
}

fn written_for(is_windows: bool, path: &str) -> String {
    // (elsewhere a `\` is a letter of the name)
    if is_windows { path.replace('/', "\\") } else { path.to_string() }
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

/// Where the name behind `gitdir: ` in a `.git` file leads, from the folder `base` of that file. None where it leads nowhere on this
/// system: what is no path here, and on Windows a name with a space or a dot at its end. Windows takes both off when it opens a path
/// and would find another folder; Git finds none. (Not for a `commondir`: there Git for Windows goes to that other folder as
/// well. `tests/native_junk_git.rs`)
pub(crate) fn named_by_gitdir(base: &Path, bytes: &[u8]) -> Option<PathBuf> {
    let named = from_bytes(bytes)?;
    (!(cfg!(windows) && loses_an_end(&named))).then(|| full_path(base.join(named)))
}

/// Whether Windows takes something off a name in this path. (`.` and `..` are no names.)
fn loses_an_end(path: &Path) -> bool {
    path.components().any(|part| match part {
        std::path::Component::Normal(name) => matches!(name.as_encoded_bytes().last(), Some(b' ' | b'.')),
        _ => false,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_windows_would_shorten_leads_nowhere_there() {
        for name in ["a ", "a.", "a. ", "...", "../a ", "a /b", "a./b", "/x/a."] {
            assert!(loses_an_end(Path::new(name)), "{name:?}");
            assert_eq!(named_by_gitdir(Path::new("/base"), name.as_bytes()).is_none(), cfg!(windows), "{name:?}");
        }
        for name in ["a", ".", "..", "../..", "a/.", "a/..", "a/", " a", ".a", "a b/c.d", "/", "/x/../a"] {
            assert!(!loses_an_end(Path::new(name)), "{name:?}");
            assert!(named_by_gitdir(Path::new("/base"), name.as_bytes()).is_some(), "{name:?}");
        }
    }

    #[test]
    fn a_path_in_a_message_has_the_separators_of_the_system() {
        for (path, on_windows) in [
            (r"C:\Program Files\Git\etc/gitconfig", r"C:\Program Files\Git\etc\gitconfig"),
            (r"C:\Users\Ann/.gitconfig", r"C:\Users\Ann\.gitconfig"),
            ("D:/work/app/.git/config", r"D:\work\app\.git\config"),
            ("//server/share/app/.git/config", r"\\server\share\app\.git\config"),
            (r"C:\Users\Ann\more", r"C:\Users\Ann\more"),
            ("", ""),
        ] {
            assert_eq!(written_for(true, path), on_windows);
            assert_eq!(written_for(false, path), path);
            assert_eq!(as_the_system_writes(path), if cfg!(windows) { on_windows } else { path });
        }
    }
}
