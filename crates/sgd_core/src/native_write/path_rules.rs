//! Which names in a tree may be written into a working folder at all: Git's `verify_path`, as a function of the system.
//!
//! libgit2's checkout validated every path it wrote; the writer of this engine does not use that checkout, and a tree
//! is data from a server. Without this rule a name such as `a/../../x` (or `.git/hooks/pre-commit`) writes outside the
//! checkout or into Git's own folder. The rule takes the system as a value so that every system's rules can be tested
//! on any machine.
//!
//! What is refused, on every system (Git's `core.protectNTFS` is on by default everywhere):
//! - an empty path or an empty part, a leading `/`, the parts `.` and `..`;
//! - `.git` in every spelling NTFS treats as the same folder: any case, followed by dots or spaces, with a `:` stream
//!   after it, and its short name `git~1`; `\` counts as a separator for this rule;
//! - a link named `.gitmodules` (same spellings, plus the short names `gitmod~1` and `gi7eba~1`).
//!
//! On macOS also the HFS+ spellings: `.git` with ignorable Unicode characters inside it.
//! On Windows also the names the system cannot hold: reserved device names (`con`, `aux`, `nul`, `com1`, `conin$`, ...,
//! also with spaces before the dot), trailing dots and spaces, and characters it does not allow.

/// The file system rules to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Windows,
    Mac,
    Other,
}

impl System {
    pub const fn here() -> System {
        if cfg!(windows) {
            System::Windows
        } else if cfg!(target_os = "macos") {
            System::Mac
        } else {
            System::Other
        }
    }
}

const SYMLINK: u32 = 0o120000;

/// HFS+ ignores these code points when it compares names.
fn hfs_ignorable(c: char) -> bool {
    matches!(c as u32, 0x200c..=0x200f | 0x202a..=0x202e | 0x206a..=0x206f | 0xfeff)
}

/// `name` is `word` in NTFS's eyes: any case, then only dots and spaces, or a `:` stream.
fn ntfs_same(name: &str, word: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix(word) else { return false };
    let rest = match rest.find(':') {
        Some(at) => &rest[..at],
        None => rest,
    };
    rest.chars().all(|c| c == '.' || c == ' ')
}

/// `name` is the 8.3 short name `<prefix>~<digit>` (what NTFS may answer to for a long name starting with it).
fn ntfs_short(name: &str, prefix: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix(prefix).and_then(|r| r.strip_prefix('~')) else { return false };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let after = &rest[digits.len()..];
    !digits.is_empty()
        && !digits.starts_with('0')
        && (after.starts_with(':') || after.chars().all(|c| c == '.' || c == ' '))
}

fn is_dot_git(part: &str, system: System) -> bool {
    if part.eq_ignore_ascii_case(".git") || ntfs_same(part, ".git") || ntfs_short(part, "git") {
        return true;
    }
    if system == System::Mac {
        let squeezed: String = part.chars().filter(|c| !hfs_ignorable(*c)).collect();
        if squeezed.eq_ignore_ascii_case(".git") {
            return true;
        }
    }
    false
}

fn is_dot_gitmodules(part: &str, system: System) -> bool {
    if part.eq_ignore_ascii_case(".gitmodules")
        || ntfs_same(part, ".gitmodules")
        || ntfs_short(part, "gitmod")
        || ntfs_short(part, "gi7eba")
    {
        return true;
    }
    if system == System::Mac {
        let squeezed: String = part.chars().filter(|c| !hfs_ignorable(*c)).collect();
        if squeezed.eq_ignore_ascii_case(".gitmodules") {
            return true;
        }
    }
    false
}

/// Why Windows cannot hold `part` as a name, if it cannot.
fn windows_cannot_hold(part: &str) -> Option<&'static str> {
    if part.ends_with('.') || part.ends_with(' ') {
        return Some("a trailing dot or space");
    }
    if part.chars().any(|c| (c as u32) < 32 || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\')) {
        return Some("a character Windows does not allow in names");
    }
    // the device name is what comes before the first dot, without the spaces that end it ("aux .txt")
    let stem = part.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_lowercase();
    let reserved = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit());
    reserved.then_some("a reserved device name")
}

/// Why `path` (a tree entry of `mode`) may not be written on `system`; `None` when it may.
pub fn refuse_path(path: &str, mode: u32, system: System) -> Option<&'static str> {
    if path.is_empty() {
        return Some("an empty name");
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Some("a name that starts at the root");
    }
    // `\` is a separator for the rules about `.`, `..` and `.git` (Git's protectNTFS), `/` for every other
    let parts: Vec<&str> = path.split('/').collect();
    for (at, part) in parts.iter().enumerate() {
        if part.is_empty() {
            return Some("an empty part in the name");
        }
        for piece in part.split('\\') {
            if piece.is_empty() {
                // `a\\b` or a trailing `\`: an empty piece is as empty as `a//b`
                return Some("an empty part in the name");
            }
            if piece == "." || piece == ".." {
                return Some("a . or .. part");
            }
            if is_dot_git(piece, system) {
                return Some("a .git folder");
            }
        }
        let last = at + 1 == parts.len();
        if last && mode == SYMLINK && part.split('\\').any(|piece| is_dot_gitmodules(piece, system)) {
            return Some("a link named .gitmodules");
        }
        if system == System::Windows
            && let Some(reason) = windows_cannot_hold(part)
        {
            return Some(reason);
        }
    }
    None
}

/// The paths of a move are parts that all mean "one name in one folder": nothing but plain components, in this
/// operating system's own reading. The writer's own lock, whatever `refuse_path` said.
pub fn only_plain_components(path: &str) -> bool {
    use std::path::Component;
    !path.is_empty()
        && std::path::Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
        && !path.starts_with('/')
        && !path.split('/').any(|part| part.is_empty() || part == "." || part == "..")
        // on Windows a `:` is a drive or a data stream and a `\` a separator, in any part
        && !(cfg!(windows) && path.contains([':', '\\']))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: u32 = 0o100644;

    fn refused(path: &str, system: System) -> bool {
        refuse_path(path, FILE, system).is_some()
    }

    #[test]
    fn dots_empty_parts_and_the_root_are_refused_everywhere() {
        for system in [System::Windows, System::Mac, System::Other] {
            for bad in ["", "/x", "a//b", "a/", ".", "..", "a/..", "../x", "a/../../x", "a/./b", "\\x", "a\\..\\x"] {
                assert!(refused(bad, system), "{bad:?} on {system:?}");
            }
            for good in ["a", "a/b", ".gitignore", "a.b/c", "..a", "a..", "...x", "x\\y"] {
                // `a..` ends in dots: only Windows cannot hold it
                if system == System::Windows && (good == "a.." || good == "x\\y") {
                    continue;
                }
                assert!(!refused(good, system), "{good:?} on {system:?}");
            }
        }
    }

    #[test]
    fn every_ntfs_spelling_of_dot_git_is_refused_on_every_system() {
        for system in [System::Windows, System::Mac, System::Other] {
            for bad in [
                ".git",
                ".GIT",
                ".Git/hooks/x",
                "a/.git/config",
                ".git.",
                ".git ",
                ".git. .",
                ".git:stream",
                "git~1",
                "GIT~1/x",
                "a\\.git\\x",
            ] {
                assert!(refused(bad, system), "{bad:?} on {system:?}");
            }
            for good in [".gitignore", ".gitattributes", ".github/x", "git~0", "xgit~1", "a.git", ".gitx"] {
                assert!(!refused(good, system), "{good:?} on {system:?}");
            }
        }
    }

    #[test]
    fn hfs_ignorable_characters_inside_dot_git_are_refused_only_on_the_mac() {
        let bad = ".g\u{200c}it/x";
        assert!(refused(bad, System::Mac));
        assert!(!refused(bad, System::Other));
        let bad = ".git\u{feff}";
        assert!(refused(bad, System::Mac));
    }

    #[test]
    fn a_link_named_dot_gitmodules_is_refused_but_a_file_of_that_name_is_not() {
        for system in [System::Windows, System::Mac, System::Other] {
            for bad in
                [".gitmodules", ".GitModules", ".gitmodules.", ".gitmodules ", "gitmod~1", "gi7eba~1", "d/.gitmodules"]
            {
                assert!(refuse_path(bad, SYMLINK, system).is_some(), "{bad:?} link on {system:?}");
                assert!(
                    refuse_path(bad, FILE, system).is_none()
                        || bad.ends_with('.') && system == System::Windows
                        || bad.ends_with(' ') && system == System::Windows,
                    "{bad:?} file on {system:?}"
                );
            }
        }
        assert!(refuse_path(".g\u{200d}itmodules", SYMLINK, System::Mac).is_some());
        assert!(refuse_path(".g\u{200d}itmodules", SYMLINK, System::Other).is_none());
    }

    #[test]
    fn windows_names_are_refused_only_on_windows() {
        for bad in [
            "aux",
            "AUX.txt",
            "aux .txt",
            "con",
            "nul",
            "com1",
            "LPT9.x",
            "conin$",
            "CONOUT$.log",
            "trail.",
            "sp ",
            "a:b",
            "a<b",
            "a*b",
            "d/nul/x",
        ] {
            assert!(refused(bad, System::Windows), "{bad:?}");
            assert!(!refused(bad, System::Other) || bad.contains("\\"), "{bad:?} is a fine name elsewhere");
        }
        for fine in ["com", "com10", "auxx", "lpt", "console.txt"] {
            assert!(!refused(fine, System::Windows), "{fine:?}");
        }
    }

    #[test]
    fn the_writers_own_lock_accepts_only_plain_components() {
        assert!(only_plain_components("a/b/c.txt"));
        for bad in ["", "/a", "a/../b", "a//b", "a/./b", "../a", "a/"] {
            assert!(!only_plain_components(bad), "{bad:?}");
        }
        #[cfg(windows)]
        for bad in ["C:/x", "C:x", "a/C:/x"] {
            assert!(!only_plain_components(bad), "{bad:?}");
        }
    }
}
