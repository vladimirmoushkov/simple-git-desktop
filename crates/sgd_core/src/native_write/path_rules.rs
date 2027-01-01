//! Which names in a tree may be written into a working folder at all: those Git takes into an index, as a function of
//! the system.
//!
//! libgit2's checkout validated every path it wrote; the writer of this engine does not use that checkout, and a tree
//! is data from a server. Without this rule a name such as `a/../../x` (or `.git/hooks/pre-commit`) writes outside the
//! checkout or into Git's own folder. The rule takes the system as a value so that every system's rules can be tested
//! on any machine.
//!
//! What is refused (Git's `core.protectNTFS` is on by default everywhere, `core.protectHFS` on the Mac; both follow the
//! repository's configuration, see [`Protect`]):
//! - an empty path or an empty part, a leading `/`, the parts `.` and `..`;
//! - `.git` in every spelling NTFS treats as the same folder: any case, followed by dots or spaces, with a `:` stream
//!   after it, and its short name `git~1`; `\` counts as a separator for this rule;
//! - a link named `.gitmodules` (same spellings, plus the short names `gitmod~1` and `gi7eba~1`).
//!
//! On macOS also the HFS+ spellings: `.git` with ignorable Unicode characters inside it.
//! On Windows also the names the system cannot hold: reserved device names (`con`, `aux`, `nul`, `com1`, `conin$`, ...,
//! also with spaces before the dot), trailing dots and spaces, and characters it does not allow.

use crate::config_value;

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

/// Git's `core.protectNTFS` and `core.protectHFS`: which spellings of Git's own names are refused besides the plain
/// ones (`.git` in any case, `.` and `..`, a link named `.gitmodules`), which no setting turns off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Protect {
    pub ntfs: bool,
    pub hfs: bool,
}

impl Protect {
    /// What Git does with no setting: NTFS spellings everywhere, HFS+ spellings on the Mac.
    pub const fn default_for(system: System) -> Protect {
        Protect { ntfs: true, hfs: matches!(system, System::Mac) }
    }

    /// The settings of `config` over the defaults of `system`; one that can't be read protects
    /// (Git stops at it).
    pub fn from_config(config: &git2::Config, system: System) -> Protect {
        let default = Protect::default_for(system);
        let protects =
            |read: config_value::Read<Option<bool>>, default| read.map_or(true, |set| set.unwrap_or(default));
        Protect {
            ntfs: protects(config_value::flag(config, "core.protectNTFS"), default.ntfs),
            hfs: protects(config_value::flag(config, "core.protectHFS"), default.hfs),
        }
    }
}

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
    !digits.is_empty() && !digits.starts_with('0') && ntfs_same(rest, &digits)
}

/// Whether `part` is Git's own folder on any system, whatever a repository's settings say.
pub(crate) fn is_dot_git_anywhere(part: &str) -> bool {
    let squeezed: String = part.chars().filter(|c| !hfs_ignorable(*c)).collect();
    ntfs_same(&squeezed, ".git") || ntfs_same(&squeezed, "git~1")
}

fn is_dot_git(part: &str, protect: Protect) -> bool {
    if part.eq_ignore_ascii_case(".git") {
        return true;
    }
    if protect.ntfs && (ntfs_same(part, ".git") || ntfs_short(part, "git")) {
        return true;
    }
    if protect.hfs {
        let squeezed: String = part.chars().filter(|c| !hfs_ignorable(*c)).collect();
        if squeezed.eq_ignore_ascii_case(".git") {
            return true;
        }
    }
    false
}

fn is_dot_gitmodules(part: &str, protect: Protect) -> bool {
    if part.eq_ignore_ascii_case(".gitmodules") {
        return true;
    }
    if protect.ntfs
        && (ntfs_same(part, ".gitmodules")
            || ntfs_short(part, "gitmod")
            || ntfs_short(part, "gi7eba")
            // (every short name NTFS may make of it: libgit2 knows them)
            || git2::is_gitmodules_on_ntfs(part.as_bytes()))
    {
        return true;
    }
    if protect.hfs {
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
    // (Microsoft's "Naming Files, Paths, and Namespaces" counts three digits outside ASCII too)
    let is_number = |rest: &str| {
        let mut chars = rest.chars();
        matches!((chars.next(), chars.next()), (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None))
    };
    let reserved = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || stem.strip_prefix("com").or_else(|| stem.strip_prefix("lpt")).is_some_and(is_number);
    reserved.then_some("a reserved device name")
}

/// Whether `name` is not the name of one file below a folder: it has an empty part or one that is `.` or `..`; on Windows also with a
/// drive, or where `\\` is what separates the parts. Asked for every entry of an index that is read and for what HEAD has beside it,
/// whatever the settings say; what may be written is [`refuse_path_with`]'s to say.
pub(crate) fn is_invalid_name(name: &[u8], windows: bool) -> bool {
    let is_no_name = |rest: &[u8]| {
        // (the part that begins here; nearly all begin with neither)
        matches!(rest.first(), None | Some(b'/'))
            || rest[0] == b'.' && matches!(rest.split(|byte| *byte == b'/').next(), Some(b"." | b".."))
    };
    is_no_name(name)
        || memchr::memchr_iter(b'/', name).any(|at| is_no_name(&name[at + 1..]))
        || windows && is_invalid_on_windows(name)
}

/// [`is_invalid_name`] for a file that is only shown. One `of_a_commit` is looked for in its tree alone, where nothing depends on the
/// system.
pub(crate) fn is_invalid_to_show(name: &str, of_a_commit: bool) -> bool {
    is_invalid_name(name.as_bytes(), cfg!(windows) && !of_a_commit)
}

fn is_invalid_on_windows(name: &[u8]) -> bool {
    name[0].is_ascii_alphabetic() && name.get(1) == Some(&b':')
        || name[0] == b'\\'
        || memchr::memchr(b'\\', name).is_some()
            && name.split(|byte| matches!(byte, b'/' | b'\\')).any(|part| part == b"..")
}

/// Whether Git refuses `path` on every system while `core.protectNTFS` is on (found by asking Git 2.56.1). [`refuse_path_with`]
/// refuses more: Git writes some of those.
fn git_refuses(path: &str) -> bool {
    path.contains('\\')
        && path.split('/').filter(|part| part.contains('\\')).any(|part| {
            let from = if part.starts_with('\\') { 2 } else { 0 };
            part.split('\\').skip(from).any(|piece| ntfs_same(piece, ".git") || ntfs_same(piece, "git~1"))
        })
}

/// Stops at the first of `names` that Git refuses, in its words.
pub(crate) fn refuse_as_git<'a>(
    repo: &git2::Repository,
    mut names: impl Iterator<Item = &'a str>,
) -> anyhow::Result<()> {
    let Some(name) = names.find(|name| git_refuses(name)) else { return Ok(()) };
    let config = config_value::as_they_are(repo).map_err(|error| super::fatal(&error))?;
    if !Protect::from_config(&config, System::here()).ntfs {
        return Ok(());
    }
    Err(crate::errors::git_error(format!("error: invalid path '{name}'"), 128))
}

/// Whether `system` cannot hold a part of `path` as a file or folder of that name. The one answer for every name that comes
/// from a server: files, references, and the folders of submodules.
pub(crate) fn cannot_be_held(path: &str, system: System) -> bool {
    system == System::Windows && path.split('/').any(|part| windows_cannot_hold(part).is_some())
}

/// Why `path` (a tree entry of `mode`) may not be written on `system` with its default settings; `None` when it may.
pub fn refuse_path(path: &str, mode: u32, system: System) -> Option<&'static str> {
    refuse_path_with(path, mode, system, Protect::default_for(system))
}

/// Why `path` (a tree entry of `mode`) may not be written on `system` under the settings `protect`; `None` when it may.
pub fn refuse_path_with(path: &str, mode: u32, system: System, protect: Protect) -> Option<&'static str> {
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
            if is_dot_git(piece, protect) {
                return Some("a .git folder");
            }
        }
        let last = at + 1 == parts.len();
        if last && mode == SYMLINK && part.split('\\').any(|piece| is_dot_gitmodules(piece, protect)) {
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

/// Whether Windows cannot create `path` below a working folder whose own path is `base_len` UTF-16 units long, unless
/// `core.longpaths` is on: a file's full path of 260 units or more (`MAX_PATH` with its end), or a folder's of 248 or
/// more (`MAX_PATH` less the 12 units of an 8.3 name). Git for Windows fails there ("Filename too long"); other
/// systems have no such limit here.
pub fn too_long_for(base_len: usize, path: &str, system: System, longpaths: bool) -> bool {
    if system != System::Windows || longpaths {
        return false;
    }
    let units = |text: &str| text.encode_utf16().count();
    if base_len + 1 + units(path) >= 260 {
        return true;
    }
    path.rfind('/').is_some_and(|at| base_len + 1 + units(&path[..at]) >= 248)
}

/// Why the writer and the removal must not act on `path` on this system, whatever the repository's settings say: a
/// name this system reads as another name (a part ending in a dot or a space, `GIT~1`, a device name, a `:`), or any
/// spelling of `.git`. The guard's rule follows `core.protectNTFS`; this one never does, since a delete or a write by
/// such a name would reach Git's own folder or another file.
pub fn alias_problem(path: &str) -> Option<&'static str> {
    let system = System::here();
    refuse_path_with(path, 0o100644, system, Protect { ntfs: true, hfs: system == System::Mac })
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
    fn an_invalid_name_is_not_that_of_one_file_below_a_folder() {
        for windows in [false, true] {
            for bad in ["", "x/", "a//b", ".", "..", "./x", "a/.", "a/..", "a/./b", "a/../b", "a/b/"] {
                assert!(is_invalid_name(bad.as_bytes(), windows), "{bad:?}, Windows {windows}");
            }
            for good in [
                "a", "a/b", ".a", "..a", "...", "a.", "a..", ".../x", "a/.b", "a/..b/c", ".git/x", "a b/ c", "ab:c",
                "1:x", "a\\b",
            ] {
                assert!(!is_invalid_name(good.as_bytes(), windows), "{good:?}, Windows {windows}");
            }
            for there_only in ["C:", "a\\.."] {
                assert_eq!(
                    is_invalid_name(there_only.as_bytes(), windows),
                    windows,
                    "{there_only:?}, Windows {windows}"
                );
            }
        }
        assert_eq!((is_invalid_to_show("C:", false), is_invalid_to_show("C:", true)), (cfg!(windows), false));
        assert!(is_invalid_to_show("a/..", true));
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
    fn the_fall_back_short_names_of_dot_gitmodules_are_refused_as_git_does() {
        // the short names behind those: a prefix of `gi7eba`, `~`, digits, eight characters in all
        for bad in [
            "gi7eb~12",
            "gi7e~123",
            "g~123456",
            "GI7EBA~1",
            "gi7eba~1 .",
            "gi7eba~1:stream",
            "gi7eb~12.",
            "gi7ebA~99",
            "gi~12345",
            "gi7~1234",
            "gi7eba~9",
            "gitmod~3",
            ".gitmodules::$DATA",
        ] {
            assert!(refuse_path(bad, SYMLINK, System::Other).is_some(), "{bad:?} as a link");
            assert!(refuse_path(bad, FILE, System::Other).is_none(), "{bad:?} as a file");
        }
        for fine in ["gi7eb~0", "gi7eb~1x", "gi7ebb~1", "xi7eba~1", "~1", "gi7eba", "gi7eba~", "g~", ""] {
            assert!(
                fine.is_empty() || refuse_path(fine, SYMLINK, System::Other).is_none(),
                "{fine:?} as a link is allowed"
            );
        }
        // libgit2's answers alone
        assert!(git2::is_gitmodules_on_ntfs(b"gi7eba~9"));
        // (a name inside a longer text: only its own bytes count)
        assert!(git2::is_gitmodules_on_ntfs(&b"gi7eba~9x"[..8]));
        for name in ["gi7eba~0", "gi7ebax~1", "gi250a~1", "gi7d29~3", "gitigno~1", ""] {
            assert!(!git2::is_gitmodules_on_ntfs(name.as_bytes()), "{name:?}");
        }
    }

    #[test]
    fn the_protect_settings_decide_which_spellings_are_refused() {
        let off = Protect { ntfs: false, hfs: false };
        let hfs_only = Protect { ntfs: false, hfs: true };
        // plain names that no setting allows
        for bad in [".git", ".GIT/x", "a/.Git", ".", ".."] {
            assert!(refuse_path_with(bad, FILE, System::Other, off).is_some(), "{bad:?}");
        }
        assert!(refuse_path_with("d/.GITMODULES", SYMLINK, System::Other, off).is_some());
        // the NTFS spellings go with protectNTFS
        for spelled in [".git.", ".git ", "git~1", ".git::$INDEX_ALLOCATION"] {
            assert!(refuse_path_with(spelled, FILE, System::Other, Protect::default_for(System::Other)).is_some());
            assert!(refuse_path_with(spelled, FILE, System::Other, off).is_none(), "{spelled:?} with protectNTFS off");
        }
        assert!(refuse_path_with("gitmod~1", SYMLINK, System::Other, off).is_none());
        // the HFS+ spellings go with protectHFS, which is on by default only on the Mac
        let spelled = ".g\u{200c}it/x";
        assert!(refuse_path_with(spelled, FILE, System::Windows, Protect { ntfs: true, hfs: true }).is_some());
        assert!(refuse_path_with(spelled, FILE, System::Windows, Protect::default_for(System::Windows)).is_none());
        assert!(refuse_path_with(spelled, FILE, System::Mac, Protect::default_for(System::Mac)).is_some());
        assert!(refuse_path_with(spelled, FILE, System::Mac, off).is_none());
        assert!(refuse_path_with(".g\u{200c}itmodules", SYMLINK, System::Other, hfs_only).is_some());
        assert_eq!(Protect::default_for(System::Mac), Protect { ntfs: true, hfs: true });
        assert_eq!(Protect::default_for(System::Windows), Protect { ntfs: true, hfs: false });
        assert_eq!(Protect::default_for(System::Other), Protect { ntfs: true, hfs: false });
    }

    #[test]
    fn a_path_longer_than_windows_allows_is_too_long_unless_long_paths_are_on() {
        let base = 40;
        let name = |n: usize| "x".repeat(n);
        // a file: 40 + 1 + 218 = 259 fits, 260 does not
        assert!(!too_long_for(base, &name(218), System::Windows, false));
        assert!(too_long_for(base, &name(219), System::Windows, false));
        // a folder: 40 + 1 + 206 = 247 fits, 248 does not (the file inside it is short)
        assert!(!too_long_for(base, &format!("{}/f", name(206)), System::Windows, false));
        assert!(too_long_for(base, &format!("{}/f", name(207)), System::Windows, false));
        // the setting, and the other systems
        assert!(!too_long_for(base, &name(400), System::Windows, true));
        assert!(!too_long_for(base, &name(400), System::Other, false));
        assert!(!too_long_for(base, &name(400), System::Mac, false));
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
            assert!(cannot_be_held(bad, System::Windows), "{bad:?}");
            assert!(!cannot_be_held(bad, System::Other), "{bad:?}");
            assert!(!refused(bad, System::Other) || bad.contains("\\"), "{bad:?} is a fine name elsewhere");
        }
        for fine in ["com", "com10", "auxx", "lpt", "console.txt"] {
            assert!(!refused(fine, System::Windows), "{fine:?}");
            assert!(!cannot_be_held(fine, System::Windows), "{fine:?}");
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
