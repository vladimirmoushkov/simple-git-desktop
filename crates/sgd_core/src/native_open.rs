//! Opening a checkout or a bare repository without a Git program: what `git rev-parse --path-format=absolute
//! --git-common-dir --absolute-git-dir --is-bare-repository --is-inside-work-tree --show-toplevel` answers, for the
//! built-in engine (`Git::native`). It uses libgit2's repository discovery with the same ceiling folders
//! (`GIT_CEILING_DIRECTORIES`), the same ownership check (`safe.directory`) and the same repository-format rules.
//! What libgit2 cannot be shown to read the way Git does (an unknown repository extension, `core.worktree`) is
//! `Unsupported`, never a guess.
//!
//! The tests compare each case with the `git rev-parse` of an installed Git (`tests/native_open.rs`); the app never
//! runs it.

use crate::Git;
use crate::errors::{git_error, unsupported_error};
use crate::model::RepositoryLocation;
use crate::native::same_path;
use crate::paths::{full_path, trim_separators};
use anyhow::Result;
use git2::{ErrorCode, Repository, RepositoryOpenFlags};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// The folder whose `.git` the search from `directory` reaches first (stopping at a ceiling folder), or `directory`
/// itself when there is none. The ownership error names it: that is the folder the user trusts or not, not the
/// subfolder they happened to open.
pub(crate) fn top_level_of(directory: &Path, ceilings: &[&Path]) -> PathBuf {
    for folder in directory.ancestors() {
        if folder != directory && ceilings.iter().any(|ceiling| same_path(ceiling, folder)) {
            break;
        }
        if folder.join(".git").exists() {
            return trimmed(folder);
        }
    }
    trimmed(directory)
}

/// What the person sees when the folder belongs to another user. Not a command to run: the setting is theirs to
/// change in their own Git configuration.
pub(crate) fn ownership_message(top_level: &Path) -> String {
    format!(
        "The folder {} belongs to another user, so it is not trusted. Add it to the safe.directory list in your \
         Git configuration, or open it while signed in as its owner.",
        top_level.display()
    )
}

/// What the person is told is on another computer: the folder a checkout was found in, or the repository that its `.git` file
/// leads to. On Windows such a folder isn't trusted by its owner, as with Git; on other systems nobody asks where it is.
fn on_another_computer(top_level: &Path) -> Option<&'static str> {
    use crate::speed_up::is_network_path;
    if !cfg!(windows) {
        return None;
    }
    // (Git follows a link that leads there, too)
    if is_network_path(top_level) || is_network_path(&crate::native_write::resolved_folder(top_level)) {
        return Some("The folder");
    }
    let file = crate::held_file::read(top_level.join(".git")).ok()?;
    let repository = crate::paths::from_bytes(file.trim_ascii_end().strip_prefix(b"gitdir: ")?)?;
    is_network_path(&top_level.join(repository)).then_some("The repository of the folder")
}

/// Why the repository of `top_level` is not opened that is on another computer and has no entry in `safe.directory`.
pub(crate) fn untrusted(top_level: &Path) -> Option<String> {
    on_another_computer(top_level).map(|what| untrusted_share(what, &name_for_the_list(top_level)))
}

/// Why a push to `folder` is refused that an entry of `safe.directory` would allow. None where its name does not begin with two
/// slashes: by the letter of a connected drive only the owner is asked, as with Git (libgit2 patch 130).
pub(crate) fn untrusted_target(folder: &Path) -> Option<String> {
    let folder = name_for_the_list(folder);
    let is_named = cfg!(windows) && folder.to_str()?.starts_with("//") && crate::speed_up::is_network_path(&folder);
    is_named.then(|| untrusted_share("The folder", &folder))
}

/// `folder` as the list has to name it.
fn untrusted_share(what: &str, folder: &Path) -> String {
    let line = line_to_type(folder).map(|line| format!("\n{line}")).unwrap_or_default();
    format!(
        "{what} {} is on another computer, so it is not trusted by itself. If you trust it, add it to the safe.directory list in \
         your Git configuration.{line}",
        folder.display()
    )
}

/// `folder` as an entry of `safe.directory` has to name it: with slashes, the long form of a share (`//?/UNC/host/x`) as
/// `//host/x`, and a drive by its letter.
fn name_for_the_list(folder: &Path) -> PathBuf {
    let folder = PathBuf::from(crate::native_write::hooks::with_slashes(folder));
    let Some(long) = folder.to_str().and_then(|text| text.strip_prefix("//?/")) else { return folder };
    match long.strip_prefix("UNC/") {
        Some(share) => PathBuf::from(format!("//{share}")),
        None if long.as_bytes().get(1) == Some(&b':') => PathBuf::from(long),
        None => folder,
    }
}

/// The command that puts `folder` on the list, if it can be typed as it stands: between double quotes no shell acts on a sign of
/// the name. The `$` of a drive (`C$/`) stays a sign.
fn line_to_type(folder: &Path) -> Option<String> {
    let name = folder.to_str()?;
    let mut rest = name.chars().peekable();
    while let Some(sign) = rest.next() {
        let acts = match sign {
            '`' | '%' | '!' | '"' | '\\' | '\u{201c}'..='\u{201f}' => true,
            '$' => rest.peek().is_some_and(|next| *next != '/'),
            _ => sign.is_control(),
        };
        if acts {
            return None;
        }
    }
    Some(format!("git config --global --add safe.directory \"{name}\""))
}

/// What the repository's own configuration says about `core.worktree`, for a repository found in `folder`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WorktreeSetting {
    /// Nothing that matters: no entry, or a linked worktree with no entry of its own (Git, like libgit2, takes its
    /// working folder from the `gitdir` file there and ignores the shared configuration's entry).
    Ignored,
    /// The repository's own entry names exactly `folder`.
    NamesTheFolder,
    /// The repository's own entry names another folder.
    NamesAnotherFolder,
    /// The entry has no value (`[core] worktree` alone): Git fails on it.
    NoValue,
    /// The entry is in a user or system configuration file only, not in the repository's `config` or `config.worktree`.
    /// Git reads the repository's own files for this setting and ignores it there; libgit2 follows it, so the working
    /// folder it reports would be another one.
    OnlyOutsideTheRepository,
}

/// The repository's own `core.worktree` entry (Some(None) has no value), or what stands for there being none.
fn own_worktree_value(
    config: &git2::Config,
    git_directory: &Path,
    common_directory: &Path,
) -> Result<Option<String>, WorktreeSetting> {
    // The repository's own files: `config` and, with `extensions.worktreeConfig`, `config.worktree` after it (that one
    // wins). Git reads `core.worktree` from the shared `config` in a linked worktree too when the extension is on, and
    // ignores it there when it is off (as libgit2 does, whose working folder is the one the `gitdir` file leads to).
    let linked = !same_path(git_directory, common_directory);
    let extension = worktree_config_extension(config);
    let worktree_file = extension.then(|| git2::Config::open(&git_directory.join("config.worktree")).ok()).flatten();
    // (what an entry says: Some(None) is an entry without a value)
    let read = |entry: git2::ConfigEntry<'_>| {
        Some(entry.has_value().then(|| entry.value().ok().map(str::to_string)).flatten())
    };
    let own_worktree = worktree_file.as_ref().and_then(|file| file.get_entry("core.worktree").ok()).and_then(read);
    let value = if let Some(value) = own_worktree {
        value
    } else if linked && !extension {
        return Err(WorktreeSetting::Ignored);
    } else {
        // (the merged configuration of a handle also holds the main working folder's `config.worktree` entries, which
        // are no setting of this checkout: only the repository's `config` and the user and system files are asked)
        let local = config.open_level(git2::ConfigLevel::Local).ok();
        match local.as_ref().and_then(|local| local.get_entry("core.worktree").ok()).and_then(read) {
            Some(value) => value,
            None if core_worktree_in_user_or_system_files(config) => {
                return Err(WorktreeSetting::OnlyOutsideTheRepository);
            }
            None => return Err(WorktreeSetting::Ignored),
        }
    };
    Ok(value)
}

/// The folder an absolute or relative `core.worktree` names as Git reports it: links are followed,
/// every other part is spelled as written, which on a disk that ignores capitals need not be the disk's spelling. None
/// when a link cannot be read or they go in a circle.
#[cfg(unix)]
fn real_path_as_written(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut resolved = PathBuf::new();
    let mut rest: Vec<std::ffi::OsString> = path.components().rev().map(|part| part.as_os_str().to_owned()).collect();
    let mut links = 0;
    while let Some(part) = rest.pop() {
        match Path::new(&part).components().next()? {
            Component::RootDir => resolved = PathBuf::from("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            _ => {
                resolved.push(&part);
                if resolved.symlink_metadata().ok()?.file_type().is_symlink() {
                    links += 1;
                    if links > 32 {
                        return None;
                    }
                    let target = std::fs::read_link(&resolved).ok()?;
                    resolved.pop();
                    rest.extend(target.components().rev().map(|part| part.as_os_str().to_owned()));
                }
            }
        }
    }
    Some(resolved)
}

/// The working folder of a checkout whose `core.worktree` names it: on Windows Git reports the disk's spelling, elsewhere
/// the spelling of the setting.
fn named_worktree(config: &git2::Config, git_directory: &Path, common_directory: &Path, workdir: &Path) -> PathBuf {
    #[cfg(unix)]
    if let Ok(Some(value)) = own_worktree_value(config, git_directory, common_directory)
        && let Some(named) = real_path_as_written(&git_directory.join(value))
    {
        return named;
    }
    #[cfg(not(unix))]
    let _ = (config, git_directory, common_directory);
    crate::native_write::resolved_folder(workdir)
}

/// Reads `core.worktree` the way Git does (the repository's own configuration files only) and compares it with `folder`,
/// the folder the search found the repository in. Every submodule Git makes names its folder (its own configuration
/// says `worktree = ../../../<path>`, relative to its Git directory, and the `.git` file in `folder` leads to it); an
/// absolute path is the same.
pub(crate) fn core_worktree_setting(
    config: &git2::Config,
    git_directory: &Path,
    common_directory: &Path,
    folder: &Path,
) -> WorktreeSetting {
    let value = match own_worktree_value(config, git_directory, common_directory) {
        Ok(value) => value,
        Err(setting) => return setting,
    };
    let Some(value) = value else { return WorktreeSetting::NoValue };
    let named = Path::new(&value);
    let resolved = if named.is_absolute() { named.to_path_buf() } else { git_directory.join(named) };
    if same_path(&resolved, folder) { WorktreeSetting::NamesTheFolder } else { WorktreeSetting::NamesAnotherFolder }
}

/// Whether a user or system configuration file (not the repository's files) has `core.worktree`.
fn core_worktree_in_user_or_system_files(config: &git2::Config) -> bool {
    use git2::ConfigLevel::{App, Global, System, XDG};
    let Ok(mut entries) = config.entries(Some("^core\\.worktree$")) else { return true };
    while let Some(entry) = entries.next() {
        match entry {
            Ok(entry) if matches!(entry.level(), System | XDG | Global | App) => return true,
            Ok(_) => {}
            Err(_) => return true,
        }
    }
    false
}

/// `extensions.worktreeConfig`, read from the repository's own `config` only: Git reads extensions nowhere else, so a
/// value in the user's file does not count.
fn worktree_config_extension(config: &git2::Config) -> bool {
    config
        .open_level(git2::ConfigLevel::Local)
        .ok()
        .and_then(|local| local.get_bool("extensions.worktreeconfig").ok())
        .unwrap_or(false)
}

/// A linked worktree whose repository says `core.bare=true` in the shared `config`, with `extensions.worktreeConfig` on
/// and no `core.bare` of its own in `config.worktree` (or `true` there): Git takes it as bare, so it has no working
/// folder (a work-tree command fails there), whatever libgit2 says.
pub(crate) fn linked_worktree_is_bare_for_git(
    config: &git2::Config,
    git_directory: &Path,
    common_directory: &Path,
) -> bool {
    if same_path(git_directory, common_directory) || !worktree_config_extension(config) {
        return false;
    }
    let bool_of = |level: Option<git2::Config>| level.and_then(|c| c.get_bool("core.bare").ok());
    let own = bool_of(git2::Config::open(&git_directory.join("config.worktree")).ok());
    let shared = bool_of(config.open_level(git2::ConfigLevel::Local).ok());
    own.or(shared).unwrap_or(false)
}

fn trimmed(path: &Path) -> PathBuf {
    trim_separators(&full_path(path))
}

/// The engine names the folders of a repository as text (in the files it writes for Git and for hooks, and in its own
/// tables), so a folder whose real path is not text is refused: read as text it would be another folder. Git works there.
fn refuse_a_folder_that_is_not_text(repository: &Repository) -> Result<()> {
    let folders = [
        ("its working folder", repository.workdir()),
        ("its Git folder", Some(repository.path())),
        ("the Git folder it shares with its other worktrees", Some(repository.commondir())),
    ];
    for (what, folder) in folders {
        let Some(folder) = folder else { continue };
        let real = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        if folder.to_str().is_none() || real.to_str().is_none() {
            return Err(unsupported_error(
                "open this repository",
                format!("the path of {what}, {}, is not UTF-8 text; nothing was changed", real.display()),
            ));
        }
    }
    Ok(())
}

/// The location of the repository `path` is in or at, or the error Git gives (`GitError`, exit code 128 for "not a
/// repository"), or `Unsupported`.
pub(crate) fn open(git: &Git, path: &Path) -> Result<RepositoryLocation> {
    let context = git.config_context();
    if let Err(reason) = context.activate() {
        return Err(unsupported_error("open this repository", reason.reason().to_string()));
    }
    let directory = trimmed(path);
    if !directory.is_dir() {
        return Err(git_error(format!("Unable to open {}: the folder does not exist.", directory.display()), -1));
    }
    git.engine().opened.fetch_add(1, Ordering::Relaxed);
    let ceilings: Vec<&Path> = context.ceilings().iter().map(PathBuf::as_path).collect();
    let repository = match Repository::open_ext(&directory, RepositoryOpenFlags::empty(), ceilings) {
        Ok(repository) => repository,
        Err(error) => {
            return Err(open_error(
                &directory,
                &context.ceilings().iter().map(PathBuf::as_path).collect::<Vec<_>>(),
                &error,
            ));
        }
    };
    refuse_a_folder_that_is_not_text(&repository)?;
    let git_directory = trimmed(repository.path());
    let common_directory = trimmed(repository.commondir());
    let config = repository.config().map_err(|error| {
        unsupported_error(
            "open this repository",
            format!("the repository's configuration cannot be read ({})", crate::config_value::said(&error)),
        )
    })?;
    if let Some(decline) = crate::native::unreadable_include(&config) {
        return Err(unsupported_error("open this repository", decline.reason().to_string()));
    }
    git.look_for_substituted(&common_directory, Some(&repository));
    match crate::other_repository::formats_of(&repository) {
        Ok(kept) => {
            if let Some(reason) = context.other_references(kept.tables) {
                return Err(unsupported_error("open this repository", format!("{reason}; nothing was changed")));
            }
            git.remember_formats(&git_directory, kept);
        }
        Err(error) => {
            return Err(unsupported_error(
                "open this repository",
                format!("the repository's format cannot be read ({})", error.message()),
            ));
        }
    }
    // A bare repository (`core.bare=true`) has no working folder whatever `core.worktree` says (Git warns that the two
    // "do not make sense" and opens it bare).
    let mut named_folder = false;
    if linked_worktree_is_bare_for_git(&config, &git_directory, &common_directory) {
        // (the shared `core.bare=true` reaches a linked worktree when `extensions.worktreeConfig` is on)
        return Err(git_error("fatal: this operation must be run in a work tree", 128));
    }
    if !repository.is_bare() {
        let found = top_level_of(&directory, &context.ceilings().iter().map(PathBuf::as_path).collect::<Vec<_>>());
        let decline = |reason: &str| Err(unsupported_error("open this repository", reason.to_string()));
        match core_worktree_setting(&config, &git_directory, &common_directory, &found) {
            WorktreeSetting::Ignored => {}
            WorktreeSetting::NamesTheFolder => named_folder = true,
            WorktreeSetting::NamesAnotherFolder => {
                return decline(
                    "core.worktree names another folder than the one the repository was found in, which is not read yet",
                );
            }
            WorktreeSetting::NoValue => return decline("core.worktree is in the configuration without a value"),
            WorktreeSetting::OnlyOutsideTheRepository => {
                return decline(
                    "core.worktree is set in a user or system configuration file, which Git ignores for this setting \
                     and libgit2 does not, so the working folder is not read yet",
                );
            }
        }
    }
    if repository.is_bare() {
        return Ok(RepositoryLocation { common_directory, git_directory, worktree_path: None, is_bare: true });
    }
    let Some(workdir) = repository.workdir() else {
        return Err(git_error("Open a checkout directory or a bare repository.", -1));
    };
    // Inside the Git directory (not the checkout): Git says it is not inside a work tree.
    if same_path(&directory, &git_directory) || directory.starts_with(&git_directory) {
        return Err(git_error("Open a checkout directory or a bare repository.", -1));
    }
    // Git reports a `core.worktree` it follows as the folder itself (its `real_path`)
    let worktree = if named_folder {
        trimmed(&named_worktree(&config, &git_directory, &common_directory, workdir))
    } else {
        trimmed(workdir)
    };
    Ok(RepositoryLocation { common_directory, git_directory, worktree_path: Some(worktree), is_bare: false })
}

/// Git's message and exit code for what libgit2 reports (`fatal: ...`, 128), or `Unsupported`.
fn open_error(directory: &Path, ceilings: &[&Path], error: &git2::Error) -> anyhow::Error {
    match error.code() {
        ErrorCode::NotFound => git_error("fatal: not a git repository (or any of the parent directories): .git", 128),
        ErrorCode::Owner => {
            let top_level = top_level_of(directory, ceilings);
            if let Some(why) = untrusted(&top_level) {
                return git_error(why, 128);
            }
            // (the folder's real name, as Git gives it: an entry of `safe.directory` is compared with that)
            let folder = crate::native_write::resolved_folder(&top_level);
            git_error(ownership_message(Path::new(&crate::native_write::hooks::with_slashes(&folder))), 128)
        }
        _ if ["extension", "repositoryformatversion", "object format"]
            .iter()
            .any(|word| error.message().contains(word)) =>
        {
            unsupported_error(
                "open this repository",
                format!("the repository format is not supported ({})", error.message()),
            )
        }
        _ => git_error(format!("fatal: {}", error.message()), 128),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn a_named_folder_keeps_its_spelling_and_loses_its_links() {
        let root = std::env::temp_dir().join(format!("simplegit-realpath-{}", crate::revisions::unique_name()));
        std::fs::create_dir_all(root.join("Real/Inner")).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        std::os::unix::fs::symlink("Real", root.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("link/Inner"), root.join("twice")).unwrap();
        let real = super::real_path_as_written;
        assert_eq!(real(&root.join("twice/../Inner/.")), Some(root.join("Real/Inner")));
        assert_eq!(real(&root.join("link")), Some(root.join("Real")));
        std::os::unix::fs::symlink("loop", root.join("loop")).unwrap();
        assert_eq!(real(&root.join("loop")), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    use super::*;

    #[test]
    fn the_list_names_a_folder_as_libgit2_does() {
        for (folder, name) in [
            ("//?/UNC/host/share/x", "//host/share/x"),
            ("//host/share/x", "//host/share/x"),
            ("S:/x", "S:/x"),
            ("//?/S:/x", "S:/x"),
            ("//?/Volume{1}/x", "//?/Volume{1}/x"),
            ("/srv/x", "/srv/x"),
        ] {
            assert_eq!(name_for_the_list(Path::new(folder)), PathBuf::from(name), "{folder}");
        }
        #[cfg(windows)]
        assert_eq!(name_for_the_list(Path::new(r"\\?\UNC\host\share\x")), PathBuf::from("//host/share/x"));
    }

    #[test]
    fn a_line_to_type_is_only_given_for_a_name_that_no_shell_acts_on() {
        for name in
            ["//host/share/x", "//localhost/C$/x", "//host/C$", "S:/a b/x", "//host/share/\u{e9}t\u{e9} (1) & 'x'"]
        {
            let line = format!("git config --global --add safe.directory \"{name}\"");
            assert_eq!(line_to_type(Path::new(name)), Some(line), "{name}");
        }
        for name in [
            "//host/share/$(calc)",
            "//host/share/$HOME",
            "//host/share/a$b",
            "//host/share/$$/x",
            "//host/share/`calc`",
            "//host/share/%PATH%",
            "//host/share/x!",
            "//host/share/a\"b",
            "//host/share/a\u{201d}; calc; \u{201c}b",
            "//host/share/a\u{201e}b",
            "//host/share/a\nb",
            "//host/share/a\\",
        ] {
            assert_eq!(line_to_type(Path::new(name)), None, "{name}");
        }
    }

    /// Git reads `extensions.*` from the repository's own `config` only: a value in the user's file is no extension.
    #[test]
    fn the_worktree_config_extension_is_read_from_the_repository_only() {
        let top = std::env::temp_dir().join(format!("simplegit-core-tests-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let (local, global, own) = (top.join("config"), top.join("global"), top.join("config.worktree"));
        std::fs::write(&local, "[core]\n\trepositoryformatversion = 1\n").unwrap();
        std::fs::write(&global, "[extensions]\n\tworktreeConfig = true\n").unwrap();
        std::fs::write(&own, "[core]\n\tworktree = /somewhere/else\n").unwrap();
        let mut config = git2::Config::new().unwrap();
        config.add_file(&global, git2::ConfigLevel::Global, false).unwrap();
        config.add_file(&local, git2::ConfigLevel::Local, false).unwrap();
        assert!(!worktree_config_extension(&config), "the user's file does not turn the extension on");
        let setting = core_worktree_setting(&config, &top, &top, &top.join("checkout"));
        assert_eq!(setting, WorktreeSetting::Ignored, "config.worktree is not read without the extension");
        std::fs::write(&local, "[core]\n\trepositoryformatversion = 1\n[extensions]\n\tworktreeConfig = true\n")
            .unwrap();
        let mut config = git2::Config::new().unwrap();
        config.add_file(&global, git2::ConfigLevel::Global, false).unwrap();
        config.add_file(&local, git2::ConfigLevel::Local, false).unwrap();
        assert!(worktree_config_extension(&config));
        let setting = core_worktree_setting(&config, &top, &top, &top.join("checkout"));
        assert_eq!(setting, WorktreeSetting::NamesAnotherFolder, "with the extension on it is read");
        let _ = std::fs::remove_dir_all(&top);
    }
}
