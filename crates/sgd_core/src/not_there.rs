//! Whether nothing is there under a name that comes out of an index or a tree. Windows does not say "not found" about a name
//! that it does not allow, such as `a*b`, and an index that was made on Linux may hold one. For a name that a person has typed
//! the system's own error is the better answer.

use std::io::{Error, ErrorKind};

/// Nothing is there: no such name, a file where a folder of the path is needed, or a name that Windows cannot have.
pub(crate) fn is_absent(error: &Error) -> bool {
    error.kind() == ErrorKind::NotADirectory || is_missing(error)
}

/// [`is_absent`] for a caller to whom a file in the place of a folder is something else.
pub(crate) fn is_missing(error: &Error) -> bool {
    error.kind() == ErrorKind::NotFound || cfg!(windows) && error.raw_os_error().is_some_and(is_impossible_name)
}

/// ERROR_INVALID_NAME and ERROR_BAD_PATHNAME. A name that is only too long (206) may well be there.
fn is_impossible_name(code: i32) -> bool {
    matches!(code, 123 | 161)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_the_system_cannot_have_is_not_there() {
        let folder = std::env::temp_dir();
        for name in ["a*b", "a?b", "a:b", "a<b", "a|b", "a\"b", "a\tb", "none"] {
            for path in
                [folder.join(name), folder.join(name).join(".gitattributes"), folder.join(name).join("deeper/x")]
            {
                let answers = [
                    std::fs::symlink_metadata(&path).unwrap_err(),
                    std::fs::metadata(&path).unwrap_err(),
                    std::fs::File::open(&path).unwrap_err(),
                    std::fs::remove_file(&path).unwrap_err(),
                    crate::plain_file::open(&path).unwrap_err(),
                ];
                assert!(answers.iter().all(is_absent), "{path:?}: {answers:?}");
            }
        }
        let codes = [123, 161, 5, 32, 206].map(is_impossible_name);
        assert_eq!(codes, [true, true, false, false, false]);
        assert!(is_absent(&ErrorKind::NotADirectory.into()) && !is_missing(&ErrorKind::NotADirectory.into()));
        assert!(!is_absent(&ErrorKind::PermissionDenied.into()));
    }

    /// The files that look at names of the index or a tree ask here, so that a new place cannot forget Windows.
    #[test]
    fn who_looks_at_names_of_the_index_asks_here() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for file in [
            "conflicts.rs",
            "native_conflict_side.rs",
            "native_ignore.rs",
            "native_attributes.rs",
            "native_rows.rs",
            "native_stale.rs",
            "native_stash_apply.rs",
            "native_write/path_removal.rs",
            "native_write/present.rs",
            "native_write/sparse_move.rs",
            "native_write/staging.rs",
            "native_write/worktree_guard.rs",
            "native_write/worktree_writer.rs",
            "stamp.rs",
        ] {
            // (Git for Windows can check the source out with its own line ends)
            let text = std::fs::read_to_string(source.join(file)).unwrap().replace("\r\n", "\n");
            let code = text.split("#[cfg(test)]\nmod ").next().unwrap();
            for (number, line) in code.lines().enumerate() {
                assert!(!line.contains("ErrorKind::NotFound"), "{file}:{}: ask not_there: {line}", number + 1);
            }
        }
    }
}
