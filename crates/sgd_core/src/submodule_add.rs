//! `git submodule add [-b <branch>] -- <url> <path>` without a Git program. What Git leaves behind, and so what this
//! writes, in Git's order and with Git's words for what it refuses:
//!
//! 1. the address: `./` and `../` are resolved against the remote of the superproject, an absolute address (a rooted
//!    path, or one with a `:`) is kept, anything else is refused (`repo URL: 'x' must be absolute or begin with ./|../`);
//! 2. the path must not be in the index, must not be ignored, and its folder must be missing or empty (a folder that
//!    already holds a repository, which Git adopts, is refused by name: that is not done here yet);
//!    `.gitmodules` must be on the disk when the repository has one (without it the new section would stand alone, and
//!    the other submodules lose their addresses with the next commit), and must not be in conflict;
//!    in a sparse checkout the path and `.gitmodules` must be inside it (Git clones first and then cannot stage them);
//! 3. the repository is cloned into `.git/modules/<path>` (the path is the name), `core.worktree` and the `.git` file
//!    connect it, and the files of its default branch (or of `origin/<branch>`, as a branch that follows it) are written;
//! 4. `.gitmodules` gets `path`, `url` (as typed) and `branch`; `.git/config` gets `submodule.<name>.url` and then
//!    `.active = true`;
//! 5. `.gitmodules` and the gitlink are staged in one index transaction.
//!
//! A call that fails after it began takes back exactly what it made: the folders and files (`Created`), the
//! `.gitmodules` as it was (or no file), and the two settings it wrote.
use crate::Git;
use crate::cancel::Cancel;
use crate::config_value::{self, Choose, shown_address};
use crate::errors::git_error;
use crate::model::RepositoryLocation;
use crate::native_ignore::IgnoreAnswer;
use crate::native_write::config_text::Written;
use crate::native_write::hooks::{HookSet, index_changed};
use crate::native_write::index_txn::IndexTxn;
use crate::native_write::sharing;
use crate::native_write::sparse::Rules;
use crate::paths::full_path;
use crate::progress::Progress;
use crate::submodule_clone::{Created, Place, cancel_that_left, checked_git_dir, pointer_to};
use crate::submodule_config::{
    Recorded, check_submodule_name, recorded_gitmodules, starts_with_dot_dot_slash, starts_with_dot_slash, unsupported,
};
use crate::submodule_folder::SubmoduleFolder;
use anyhow::Result;
use git2::Config;
use std::path::Path;

const OP: &str = "add a submodule";
const GITLINK: u32 = 0o160000;

fn fatal(error: &git2::Error) -> anyhow::Error {
    if let Some(refusal) = crate::errors::match_limit("do this", error) {
        return refusal;
    }
    git_error(format!("fatal: {}", error.message()), 128)
}

/// Refuses while the sections of the other submodules would not be in the `.gitmodules` that is written and staged: the file
/// is not on the disk, and the index or the last commit has it. And while it is in conflict, which staging it would record
/// as resolved (Git does; a known difference).
fn refuse_without_gitmodules(repo: &git2::Repository, modules_file: &Path) -> Result<()> {
    const FILE: &str = ".gitmodules";
    let recorded = recorded_gitmodules(repo).map_err(|error| fatal(&error))?;
    match modules_file.symlink_metadata() {
        Ok(_) if matches!(recorded, Recorded::InConflict) => {
            return Err(git_error(
                format!(
                    "fatal: {FILE} is in conflict, and adding a submodule would record it as resolved. Resolve it first."
                ),
                128,
            ));
        }
        Ok(_) => return Ok(()),
        Err(error) if crate::not_there::is_absent(&error) => {}
        Err(error) => return Err(git_error(format!("fatal: could not read {FILE}: {error}"), 128)),
    }
    let way_out = match recorded {
        Recorded::Nowhere => return Ok(()),
        Recorded::Commit(_) => {
            "Its deletion is staged: commit that first, or bring the file back, and add the submodule again"
        }
        Recorded::InConflict => {
            "It is in conflict: resolve that first, with the file in its place, and add the submodule again"
        }
        Recorded::Index(_) => {
            "Bring the file back (discard its deletion), or commit its deletion first, and add the submodule again"
        }
    };
    Err(git_error(
        format!(
            "fatal: please make sure that the {FILE} file is in the working tree\n{way_out}. Otherwise the addresses of \
the other submodules would be lost."
        ),
        128,
    ))
}

/// Refuses what could not be staged in a sparse checkout: the new submodule, or `.gitmodules`, is outside it. Git finds out
/// after the clone and leaves the folder and a setting behind.
///
/// The path is asked about as the folder it is, as Git's add does: in a cone, a new folder beside the cone's own is outside,
/// though a file of that name would be inside (and so is the submodule's entry, once it is in the index).
/// `end`: what is said last (after the clone something was made, and taking it back can fail).
fn refuse_outside(repo: &git2::Repository, relative: &str, end: &str) -> Result<()> {
    let rules = Rules::read(repo, OP)?;
    let outside = |what: &str, way_out: &str| {
        Err(git_error(
            format!(
                "fatal: {what} is outside the sparse checkout, so it could not be staged. {way_out}, then add the submodule again{end}."
            ),
            128,
        ))
    };
    if !rules.contains(format!("{relative}/").as_bytes()) {
        let way_out =
            "Choose a folder inside it, or add this one to the sparse checkout first (git sparse-checkout add)";
        return outside(&format!("the folder '{relative}'"), way_out);
    }
    if !rules.contains(b".gitmodules") {
        return outside("the file .gitmodules", "Add it to the patterns of the sparse checkout first");
    }
    Ok(())
}

impl Git {
    /// The native `add_submodule`; the caller holds the write lock. The answer: the files that could not be
    /// written, and what the clone left out.
    pub(crate) fn native_add_submodule(
        &self,
        checkout: &RepositoryLocation,
        url: &str,
        relative: &str,
        branch: Option<&str>,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        cancel.check()?;
        let worktree = checkout
            .worktree_path
            .clone()
            .ok_or_else(|| git_error("fatal: this operation must be run in a work tree", 128))?;
        let repo = self.open_for_submodules(checkout)?;
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
        crate::native_write::interrupted_merge::before_write(&repo, OP)?;
        crate::native_write::stopped_switch::before_write(self, &repo, cancel)?;
        // (typed by a person, or pasted with its accents in pieces)
        let composes = crate::same_names::composes(&config);
        let relative = crate::same_names::named(&worktree, relative.to_string(), composes, |_| false);
        let relative = relative.as_str();
        // 1. the address
        let realrepo = if starts_with_dot_dot_slash(url) || starts_with_dot_slash(url) {
            Self::resolve_relative(checkout, &repo, &config, url, None, &mut Vec::new())?
        } else if url.starts_with(['/', '\\']) || url.contains(':') {
            url.to_string()
        } else {
            return Err(git_error(format!("fatal: repo URL: '{url}' must be absolute or begin with ./|../"), 128));
        };
        // the name is the path
        let name = relative;
        if !check_submodule_name(name) {
            return Err(git_error(format!("fatal: '{name}' is not a valid submodule name"), 128));
        }
        // 2. the path: the sparse checkout, the index, the ignore rules, the folder
        refuse_outside(&repo, relative, "; nothing was changed")?;
        {
            let index = repo.index().map_err(|error| fatal(&error))?;
            let below = format!("{relative}/");
            if let Some(entry) = index.get_path(Path::new(relative), 0) {
                let text = if entry.mode == GITLINK {
                    format!("fatal: '{relative}' already exists in the index")
                } else {
                    format!("fatal: '{relative}' already exists in the index and is not a submodule")
                };
                return Err(git_error(text, 128));
            }
            if index.iter().any(|entry| entry.path.starts_with(below.as_bytes())) {
                return Err(git_error(format!("fatal: '{relative}' already exists in the index"), 128));
            }
        }
        if config_value::flag(&config, "core.ignorecase").unsupported(OP)?.unwrap_or(false) {
            refuse_other_capitals(&repo, relative)?;
        }
        match self.paths_ignored(checkout, &[&format!("{relative}/")]).into_iter().next() {
            Some(IgnoreAnswer::Ignored) => {
                return Err(git_error(
                    format!(
                        "'{relative}' is ignored by a rule in a .gitignore file, so the submodule would be left out of every list of changes. \
Choose another folder, or change that rule and add the submodule again."
                    ),
                    1,
                ));
            }
            Some(IgnoreAnswer::CannotTell(reason)) => {
                return Err(unsupported("add a submodule", format!("the ignore rules cannot be read here ({reason})")));
            }
            _ => {}
        }
        let folder = SubmoduleFolder::of(&worktree, relative)?;
        let gitdir = checked_git_dir(&checkout.git_directory, name)?;
        // what a killed add of the same submodule left: it is gone on with
        let unfinished = crate::submodule_unfinished::is_ours(&gitdir, &realrepo);
        let mut placed = false;
        if unfinished && folder.symlink_metadata().is_ok_and(|metadata| metadata.is_dir()) {
            let gitdir = full_path(&gitdir);
            let pointer = pointer_to(&gitdir, &folder);
            crate::submodule_unfinished::clear_pointer(&folder, &pointer, true);
            placed = crate::submodule_unfinished::is_checked_out(&folder, &gitdir, &pointer, branch);
            if !placed && std::fs::read_dir(&folder).is_ok_and(|mut entries| entries.next().is_some()) {
                return Err(git_error(
                    format!(
                        "fatal: Adding this submodule was interrupted while its files were written to '{relative}'. Take what you \
want to keep out of that folder, remove the folder, and add the submodule again: what was downloaded is used."
                    ),
                    128,
                ));
            }
        }
        if !placed && let Ok(metadata) = folder.symlink_metadata() {
            if folder.join(".git").symlink_metadata().is_ok() {
                return Err(unsupported(
                    "add a submodule",
                    format!("the folder '{relative}' already holds a repository, which Git would adopt"),
                ));
            }
            let empty = metadata.is_dir()
                && !metadata.file_type().is_symlink()
                && std::fs::read_dir(&folder).is_ok_and(|mut entries| entries.next().is_none());
            if !empty {
                return Err(git_error(format!("fatal: '{relative}' already exists and is not a valid git repo"), 128));
            }
        }
        if !unfinished && gitdir.symlink_metadata().is_ok() {
            let remotes = Config::open(&gitdir.join("config"))
                .ok()
                .map(|config| {
                    let mut lines = Vec::new();
                    if let Ok(entries) = config.entries(Some(r"^remote\..*\.url$")) {
                        let mut entries = entries;
                        while let Some(Ok(entry)) = entries.next() {
                            let key = String::from_utf8_lossy(entry.name_bytes()).into_owned();
                            let remote = key.trim_start_matches("remote.").trim_end_matches(".url").to_string();
                            let address = if entry.has_value() { entry.value_bytes() } else { b"" };
                            lines.push(format!("  {remote}\t{}", shown_address(&String::from_utf8_lossy(address))));
                        }
                    }
                    lines
                })
                .unwrap_or_default();
            return Err(git_error(
                format!(
                    "fatal: A repository for a submodule named '{name}' is here already, kept from an earlier one, with the \
remotes:\n{}\nThe new one would come from\n  {}\nThe app does not guess whether they are the same. Choose another folder for the new \
submodule; the kept repository is in .git/modules.",
                    remotes.join("\n"),
                    shown_address(&realrepo)
                ),
                128,
            ));
        }
        let modules_file = worktree.join(".gitmodules");
        // Git clones, writes through the link and then cannot stage it: an index never holds that link
        if modules_file.symlink_metadata().is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(git_error(
                "error: invalid path '.gitmodules' (it is a symbolic link); nothing was changed",
                128,
            ));
        }
        if let Err(error) = std::fs::read(&modules_file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(git_error(format!("fatal: could not read .gitmodules: {error}"), 128));
        }
        refuse_without_gitmodules(&repo, &modules_file)?;
        // (asked before the clone, too: a pattern that can't be used stops it here)
        crate::submodule_in_use::takes_in(&config, relative).unsupported(OP)?;
        cancel.check()?;
        let own_config = checkout.common_directory.join("config");
        let mut hooks = HookSet::locate(self, &repo, OP)?;
        hooks.ensure_runnable(OP, &["post-index-change"])?;
        // 3. the repository and its files
        let mut created = Created::default();
        if unfinished {
            if !placed {
                crate::submodule_unfinished::clear_locks(&gitdir, &folder);
            }
            crate::submodule_unfinished::mark(&gitdir).map_err(|error| {
                git_error(format!("fatal: could not write in '{}': {error}", gitdir.display()), 128)
            })?;
        }
        let place = Place {
            name,
            path: relative,
            folder: folder.clone(),
            url: &realrepo,
            recorded: None,
            branch,
            config: &config,
        };
        if !placed && let Err(error) = self.place_submodule(checkout, &place, progress, cancel, None, &mut created) {
            return Err(created.undo_after(error));
        }
        // a test's chance to be the other program that writes while the clone runs
        let _ = crate::native_write::failpoint("submodule-add:placed");
        // 4 and 5
        let mut modules_written = None;
        let mut settings_written = None;
        let outcome = (|| -> Result<()> {
            cancel.check()?;
            // (the patterns can be others since the clone began)
            refuse_outside(&repo, relative, "")?;
            // (each file is read, changed and replaced under one lock: what another program saved during the clone is in it)
            let section = |key: &str| format!("submodule.{name}.{key}");
            let (path_key, url_key, branch_key) = (section("path"), section("url"), section("branch"));
            let mut declared = vec![(path_key.as_str(), relative), (url_key.as_str(), url)];
            declared.extend(branch.filter(|branch| !branch.is_empty()).map(|branch| (branch_key.as_str(), branch)));
            modules_written = Some({
                // (a new `.gitmodules` is shared like the files of the repository, one that is there keeps its mode)
                let _only = sharing::enter();
                sharing::take(&config, OP, &[&worktree.join(".gitmodules.lock")])?;
                // (asked again: the file can have gone, or come into conflict, while the clone ran)
                Written::write(&modules_file, OP, |_| {
                    refuse_without_gitmodules(&repo, &modules_file)?;
                    Ok(declared)
                })?
            });
            let active_key = section("active");
            settings_written = Some(Written::write(&own_config, OP, |_| {
                let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
                let mut settings = vec![(url_key.as_str(), realrepo.as_str())];
                if !crate::submodule_in_use::takes_in(&config, relative).unsupported(OP)? {
                    settings.push((active_key.as_str(), "true"));
                }
                Ok(settings)
            })?);
            cancel.check()?;
            let mut txn = IndexTxn::begin(&worktree, "add a submodule")?;
            txn.stage(".gitmodules").map_err(|error| fatal(&error))?;
            txn.stage(relative).map_err(|error| fatal(&error))?;
            // a racy file is compared as `git add` reads it (a converted one keeps its size)
            crate::native_write::staging::smudge_racy_entries(&mut txn, self, "add a submodule")
                .map_err(|error| fatal(&error))?;
            txn.commit().map_err(|error| fatal(&error))
        })();
        match outcome {
            Ok(()) => {
                crate::submodule_unfinished::unmark(&gitdir);
                index_changed(&mut hooks, false);
                Ok(created.notices.into_iter().chain(created.left_out).collect())
            }
            Err(error) => {
                // back to what was there: the two settings, `.gitmodules`, and the folders and files this call made
                let mut left = Vec::new();
                // a test's chance to take `config.lock` before the undo
                let _ = crate::native_write::failpoint("submodule-add:undo");
                if let Some(written) = &settings_written {
                    left.extend(written.take_back_settings(OP, ("submodule", name), &["active", "url"]));
                }
                if let Some(written) = &modules_written {
                    left.extend(written.take_back_whole(OP, "the new submodule"));
                }
                let error = created.undo_after(error);
                if left.is_empty() {
                    return Err(error);
                }
                let said = cancel_that_left(&error).map_or_else(|| format!("{error:#}"), str::to_string);
                Err(git_error(
                    format!(
                        "{said}\n\nThe submodule was not added, and this was left behind. Review it before \
                         retrying.\n\n{}",
                        left.join("\n")
                    ),
                    -1,
                ))
            }
        }
    }
}

/// Refuses a path whose folder, or the path itself as a folder, is in the index in other capitals, where `core.ignorecase` says
/// that they do not count. The new entry would get the spelling of the index and `.gitmodules` the one that was typed, as
/// with Git 2.56.1: then the submodule is under a path that `.gitmodules` does not have.
fn refuse_other_capitals(repo: &git2::Repository, relative: &str) -> Result<()> {
    let index = repo.index().map_err(|error| fatal(&error))?;
    let whole = format!("{relative}/");
    // (as the staging chooses: the deepest folder that is there counts, in the spelling of its first entry)
    let found = whole.match_indices('/').rev().find_map(|(end, _)| {
        let same = |path: &[u8]| path.get(..=end).is_some_and(|it| it.eq_ignore_ascii_case(&whole.as_bytes()[..=end]));
        index.iter().find(|entry| same(&entry.path)).map(|entry| (end, entry.path))
    });
    let Some((end, path)) = found.filter(|(end, path)| path[..*end] != whole.as_bytes()[..*end]) else { return Ok(()) };
    let there = String::from_utf8_lossy(&path[..end]);
    let advice = match end == relative.len() {
        true => "Choose another name".to_string(),
        false => format!("Use the path '{there}{}'", whole[end..].trim_end_matches('/')),
    };
    Err(unsupported(
        OP,
        format!(
            "the folder '{}' is in the repository as '{there}', and capitals do not count here (core.ignorecase); \
             nothing was changed. {advice}.",
            &whole[..end]
        ),
    ))
}
