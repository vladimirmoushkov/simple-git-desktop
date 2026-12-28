//! Whether the `pre-push` hook uploads the content of the Git LFS pointers a push sends.
//!
//! A push that works with Git has to work here, so a hook that calls git-lfs runs as Git runs it and its exit code
//! decides. Where nobody would upload the content, the engine does ([`super::upload`]): there is no hook, Git ignores it (it
//! is not executable), the settings switch it off, or neither it nor what it starts names git-lfs. This is a guess from the
//! text of the hook.

use crate::Git;
use crate::native_write::hooks::{HookSet, configured_folder};
use git2::Repository;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Why nothing uploads the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Missing {
    NoHook,
    NotExecutable,
    /// `hook.pre-push.enabled` says no: a hook that would call git-lfs may be there, and does not run.
    SwitchedOff,
    /// The hook does not call git-lfs, as far as can be seen.
    OtherHook,
    /// The hook starts lefthook, which may keep to itself that git-lfs failed.
    Lefthook,
    /// The hook lets a push through where git-lfs is not installed, and it is not.
    NoProgram,
}

/// How much of a file is looked at.
const READ_LIMIT: u64 = 256 * 1024;

/// Files that tell a hook manager what to run: the word that names the manager in the hook, and its files in the
/// checkout's root.
const MANAGERS: [(&str, &[&str]); 3] = [
    (
        "husky",
        &[
            ".husky/pre-push",
            "package.json",
            ".huskyrc",
            ".huskyrc.json",
            ".huskyrc.js",
            ".huskyrc.yml",
            ".huskyrc.yaml",
        ],
    ),
    ("lefthook", &LEFTHOOK_FILES),
    ("pre-commit", &[".pre-commit-config.yaml"]),
];

/// Its page on configuration names these (lefthook.dev/configuration). It also runs git-lfs's hook by itself, and its page
/// on Git LFS says that the errors of that are suppressed where the project does not "require" Git LFS. So a push that it
/// lets through says nothing about the upload: only a command of the person's own in its file counts, as for any manager.
const LEFTHOOK_FILES: [&str; 30] = [
    "lefthook.yml",
    ".lefthook.yml",
    ".config/lefthook.yml",
    "lefthook.yaml",
    ".lefthook.yaml",
    ".config/lefthook.yaml",
    "lefthook.toml",
    ".lefthook.toml",
    ".config/lefthook.toml",
    "lefthook.json",
    ".lefthook.json",
    ".config/lefthook.json",
    "lefthook.jsonc",
    ".lefthook.jsonc",
    ".config/lefthook.jsonc",
    "lefthook-local.yml",
    ".lefthook-local.yml",
    ".config/lefthook-local.yml",
    "lefthook-local.yaml",
    ".lefthook-local.yaml",
    ".config/lefthook-local.yaml",
    "lefthook-local.toml",
    ".lefthook-local.toml",
    ".config/lefthook-local.toml",
    "lefthook-local.json",
    ".lefthook-local.json",
    ".config/lefthook-local.json",
    "lefthook-local.jsonc",
    ".lefthook-local.jsonc",
    ".config/lefthook-local.jsonc",
];

/// None: the `pre-push` hook Git would run (`core.hooksPath` included) calls git-lfs, itself or one level down.
///
/// A hook of the configuration counts as well as the file: all of them run.
pub(crate) fn missing(git: &Git, repo: &Repository, hooks: &HookSet) -> Option<Missing> {
    if hooks.is_off("pre-push") {
        return Some(Missing::SwitchedOff);
    }
    let commands = hooks.commands("pre-push");
    let starts_lfs = |command: &&[u8]| {
        let files = paths_in(command).into_iter().map(|name| hooks.working_directory().join(name));
        calls_lfs(command) || files.into_iter().any(|file| calls_lfs(&head(&file)))
    };
    if commands.iter().any(starts_lfs) {
        return None;
    }
    let by_file = missing_in_file(git, repo, hooks);
    // (there is a hook, and it is another one)
    if by_file == Some(Missing::NoHook) && !commands.is_empty() { Some(Missing::OtherHook) } else { by_file }
}

fn missing_in_file(git: &Git, repo: &Repository, hooks: &HookSet) -> Option<Missing> {
    let Some(hook) = hooks.find("pre-push") else {
        let folder = configured_folder(git, repo).ok().flatten().unwrap_or_else(|| repo.commondir().join("hooks"));
        let ignored = cfg!(unix) && folder.join("pre-push").is_file();
        return Some(if ignored { Missing::NotExecutable } else { Missing::NoHook });
    };
    let text = head(&hook);
    if calls_lfs(&text) {
        return (gives_up_quietly(&text) && !program_found(git)).then_some(Missing::NoProgram);
    }
    let found = started_by(&hook, &text, hooks.working_directory()).iter().any(|file| calls_lfs(&head(file)));
    let lefthook = || code_lines(&text).any(|line| line.windows(8).any(|part| part == b"lefthook"));
    (!found).then(|| if lefthook() { Missing::Lefthook } else { Missing::OtherHook })
}

/// The first part of a file; empty when it cannot be read (then it names nothing).
fn head(file: &Path) -> Vec<u8> {
    let mut text = Vec::new();
    // (a pipe or a device is not opened: it could wait for ever)
    if file.is_file()
        && let Ok(file) = std::fs::File::open(file)
    {
        let _ = file.take(READ_LIMIT).read_to_end(&mut text);
    }
    text
}

/// The files a hook starts that can be told from its text.
fn started_by(hook: &Path, text: &[u8], checkout: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(folder) = hook.parent() {
        // a runner of all files of a folder, and the hook that pre-commit found and kept
        if let Ok(entries) = std::fs::read_dir(folder.join("pre-push.d")) {
            files.extend(entries.flatten().map(|entry| entry.path()));
        }
        files.push(folder.join("pre-push.legacy"));
        // husky: `core.hooksPath` is `.husky/_`, whose files start the one of the same name above
        if folder.file_name().is_some_and(|name| name == "_") {
            files.extend(folder.parent().map(|above| above.join("pre-push")));
        }
        for name in paths_in(text) {
            files.push(checkout.join(name));
            files.push(folder.join(name));
        }
    }
    for (manager, names) in MANAGERS {
        if text.windows(manager.len()).any(|part| part == manager.as_bytes()) {
            files.extend(names.iter().map(|name| checkout.join(name)));
        }
    }
    files
}

/// The paths in a script: `scripts/push.sh`, and `push.sh` of `"$(dirname "$0")/push.sh"`.
fn paths_in(text: &[u8]) -> Vec<&str> {
    code_lines(text)
        .flat_map(|line| line.split(|b| b.is_ascii_whitespace() || b"\"'`;|&(){}<>=".contains(b)))
        .filter(|word| word.contains(&b'/'))
        .filter_map(|word| std::str::from_utf8(word).ok())
        .map(|word| word.trim_start_matches('/'))
        .filter(|word| !word.is_empty())
        .collect()
}

/// The lines that are not a comment.
fn code_lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(|b| *b == b'\n')
        .map(<[u8]>::trim_ascii)
        .filter(|line| !line.starts_with(b"#") && !line.starts_with(b"//"))
}

/// Whether a line names git-lfs other than to look for it or to print something.
fn calls_lfs(text: &[u8]) -> bool {
    code_lines(text).any(|line| commands(line).into_iter().any(|command| names_lfs(command) && !only_asks(command)))
}

/// The commands of a line: cut at `;`, `|`, `&`, braces and parentheses outside quotes, and at a comment.
fn commands(line: &[u8]) -> Vec<&[u8]> {
    let (mut found, mut start, mut quote, mut escaped) = (Vec::new(), 0, None, false);
    for (at, &byte) in line.iter().enumerate() {
        if escaped {
            escaped = false;
        } else if byte == b'\\' && quote != Some(b'\'') {
            escaped = true;
        } else if let Some(open) = quote {
            if byte == open {
                quote = None;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == b'#' && at > 0 && line[at - 1].is_ascii_whitespace() {
            found.push(&line[start..at]);
            return found;
        } else if byte == b'&'
            && (matches!(at.checked_sub(1).map(|before| line[before]), Some(b'>' | b'<'))
                || line.get(at + 1) == Some(&b'>'))
        {
            // a redirection: `>&2`, `&>file`
        } else if b";|&(){}".contains(&byte) {
            found.push(&line[start..at]);
            start = at + 1;
        }
    }
    found.push(&line[start..]);
    found
}

/// `lfs` as a word of its own: `git lfs`, `git-lfs`, `"lfs"`, not `.lfsconfig` or `skip_lfs`.
fn names_lfs(command: &[u8]) -> bool {
    let word = |byte: Option<&u8>| byte.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    (0..command.len().saturating_sub(2)).any(|at| {
        command[at..at + 3].eq_ignore_ascii_case(b"lfs")
            && !word(at.checked_sub(1).and_then(|before| command.get(before)))
            && !word(command.get(at + 3))
    })
}

/// `command -v git-lfs`, `echo "... Git LFS ..."` and the like.
fn only_asks(command: &[u8]) -> bool {
    let mut words = command
        .split(|b| b.is_ascii_whitespace())
        .filter(|word| !word.is_empty())
        .skip_while(|word| [&b"if"[..], b"then", b"else", b"elif", b"do", b"while", b"until", b"!"].contains(word));
    match words.next() {
        Some(b"command") => words.next().is_some_and(|option| option.eq_ignore_ascii_case(b"-v")),
        Some(first) => {
            [&b"which"[..], b"type", b"hash", b"echo", b"printf", b"print", b"[", b"[[", b"test"].contains(&first)
        }
        None => false,
    }
}

/// An old text of git-lfs's own hook: `command -v git-lfs ... || { ...; exit 0; }` lets the push through without the
/// program.
fn gives_up_quietly(text: &[u8]) -> bool {
    code_lines(text).any(|line| {
        line.starts_with(b"command -v git-lfs ")
            && commands(line).into_iter().any(|command| command.trim_ascii() == b"exit 0")
    })
}

fn program_found(git: &Git) -> bool {
    let name = if cfg!(windows) { "git-lfs.exe" } else { "git-lfs" };
    git.variable_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|folder| folder.is_absolute() && is_program(&folder.join(name)))
    })
}

fn is_program(file: &Path) -> bool {
    std::fs::metadata(file).is_ok_and(|found| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            found.is_file() && found.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        found.is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_that_calls_git_lfs_is_told_from_one_that_only_names_it() {
        for calls in [
            "git lfs pre-push \"$@\"",
            "  exec git-lfs pre-push \"$@\"",
            "npm test && git lfs pre-push \"$@\" || exit 1",
            "if command -v git-lfs >/dev/null; then git lfs pre-push \"$@\"; fi",
            "command git lfs pre-push \"$@\"",
            "\"/c/Program Files/Git LFS/git-lfs.exe\" pre-push \"$@\"",
            "subprocess.call([\"git\", \"lfs\", \"pre-push\"])",
            "      run: git lfs pre-push {1} {2}",
            "\"pre-push\": \"npm test && git lfs pre-push\"",
        ] {
            assert!(calls_lfs(format!("#!/bin/sh\n{calls}\n").as_bytes()), "{calls}");
        }
        for not in [
            "# git lfs pre-push \"$@\"",
            "npm test # not git lfs pre-push",
            "command -v git-lfs >/dev/null 2>&1 || { echo >&2 \"Git LFS (git-lfs) is missing; see git lfs\"; exit 2; }",
            "if ! which git-lfs; then exit 1; fi",
            "test -f .lfsconfig",
            "cat .lfsconfig",
            "skip_lfs: true",
            "",
        ] {
            assert!(!calls_lfs(format!("#!/bin/sh\n{not}\n").as_bytes()), "{not}");
        }
    }

    #[test]
    fn the_paths_a_script_names_are_found() {
        let text =
            b"#!/bin/sh\n. \"$(dirname \"$0\")/_/husky.sh\"\nsh scripts/push.sh \"$@\"\n# other/file\n\"${0%/*}/h\"\n";
        let found = paths_in(text);
        for wanted in ["_/husky.sh", "scripts/push.sh", "h"] {
            assert!(found.contains(&wanted), "{wanted}: {found:?}");
        }
        assert!(!found.contains(&"other/file"));
    }

    /// The reason is the setting, not the file, which may be as executable as it likes.
    #[test]
    fn a_hook_that_is_switched_off_is_not_said_to_be_another_one() {
        let home = crate::index_tests::common::Sandbox::new("lfs_hook_off");
        crate::index_tests::common::git_executable();
        let git = Git::native(Vec::new());
        let repo = Repository::init(home.path(&["repo"])).unwrap();
        let file = repo.path().join("hooks").join("pre-push");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let reason = || missing(&git, &repo, &HookSet::locate(&git, &repo, "push").unwrap());
        let mut config = repo.config().unwrap();
        for enabled in [true, false] {
            config.set_bool("hook.pre-push.enabled", enabled).unwrap();
            let off = (!enabled).then_some(Missing::SwitchedOff);
            crate::index_tests::common::write_hook(&file, "#!/bin/sh\ngit lfs pre-push \"$@\"\n").unwrap();
            assert_eq!(reason(), off);
            crate::index_tests::common::write_hook(&file, "#!/bin/sh\nnpm test\n").unwrap();
            assert_eq!(reason(), off.or(Some(Missing::OtherHook)));
            std::fs::remove_file(&file).unwrap();
            assert_eq!(reason(), off.or(Some(Missing::NoHook)));
        }
    }
}
