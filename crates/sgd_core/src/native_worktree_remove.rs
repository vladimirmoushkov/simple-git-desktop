//! `git worktree remove` without Git: the refusals Git gives (not a worktree, the main one, a locked one, a folder that
//! is not what the registration says, populated submodules, a worktree with changes), then the removal of the
//! worktree's folder and of its registration under `<common>/worktrees/<id>`.
//!
//! **Without `--force`** the worktree is clean (the engine's own status says so; ignored files do not count, as in
//! Git), and the tracked files go through the guard and the writer of a move
//! ([`prove_move`](crate::native_write::worktree_guard::prove_move) and
//! [`apply`](crate::native_write::worktree_writer::apply)): every file is proven to hold what HEAD and the index
//! have before it is removed, so nothing but committed content is deleted by that part. What is left (ignored files
//! and empty folders) is deleted only when the ignore reader says it is ignored; anything else that appeared since is
//! kept and named, and then the worktree stays registered.
//!
//! **With `--force`** (once: unclean or with submodules; twice: also locked) everything in the folder goes, as Git
//! does, with one difference on purpose: a link or junction inside the worktree is removed as a link and never
//! followed (Git for Windows follows a junction and deletes what it points to).
//!
//! **Order and what a stop leaves:** the folder first (its `.git` file last), then the registration. A stop before the
//! folder is gone leaves a registered worktree that is whole or missing only files that HEAD has; a stop after it
//! leaves a registered worktree whose folder is missing, which a second removal (or `git worktree prune`) finishes.
//! Unlike Git, a folder that could not be deleted completely keeps its registration, so the worktree can still be
//! removed again.

use crate::Git;
use crate::model::{RepositoryLocation, Worktree};
use crate::native_ignore::IgnoreAnswer;
use crate::native_worktrees::{
    Context, Registered, clean_os, context, find, lock_reason, real_text, refuse_submodules,
};
use crate::native_write::checkout_guards::Change;
use crate::native_write::worktree_guard::{MoveRequest, Wording, prove_move};
use crate::native_write::worktree_writer;
use crate::native_write::{self, failpoint, partial_error};
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{ObjectType, Repository, TreeWalkMode, TreeWalkResult};
use std::path::{Path, PathBuf};

const REMOVE: &str = "remove a worktree";

const WORDING: Wording = Wording {
    verb: "removal",
    keep_advice: "Please commit your changes or stash them before you remove the worktree.",
    move_advice: "Please move or remove them before you remove the worktree.",
};

/// What the disk has at a path, looked at without following a link, a junction or any other reparse point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Missing,
    File,
    Link,
    Dir,
    /// It cannot be looked at: not "missing".
    Unreadable,
}

fn see(path: &Path) -> Kind {
    match std::fs::symlink_metadata(path) {
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            Kind::Missing
        }
        Err(_) => Kind::Unreadable,
        Ok(meta) if meta.file_type().is_symlink() || crate::native::is_reparse_point(path) => Kind::Link,
        Ok(meta) if meta.is_dir() => Kind::Dir,
        Ok(_) => Kind::File,
    }
}

fn nothing_changed(cause: impl std::fmt::Display) -> anyhow::Error {
    git_error(format!("fatal: {cause}; nothing was changed"), 128)
}

/// Runs a named step: an injected failure (or a death) is reported as the removal's own failure.
fn step(name: &str, changed: bool) -> Result<()> {
    match failpoint(name) {
        Ok(()) => Ok(()),
        Err(error) if changed => Err(partial_error(
            REMOVE,
            format!(
                "{error}. Some files of the worktree are gone (they were the committed ones); remove it again to finish."
            ),
        )),
        Err(error) => Err(nothing_changed(error)),
    }
}

/// `git worktree remove [-f [-f]] -- <worktree>`, run from `location` (a checkout other than the worktree itself).
pub(crate) fn remove(git: &Git, location: &RepositoryLocation, worktree: &Worktree, force: u8) -> Result<()> {
    let ctx = context(git, location, REMOVE)?;
    let arg = worktree.path.to_string_lossy().into_owned();
    let all = crate::native_worktrees::registered(&ctx);
    let Some(found) = find(&ctx, &all, &arg) else {
        return Err(git_error(format!("fatal: '{arg}' is not a working tree"), 128));
    };
    if found.main {
        return Err(git_error(format!("fatal: '{arg}' is a main working tree"), 128));
    }
    if force < 2
        && let Some(reason) = lock_reason(&found.admin)
    {
        let head = if reason.is_empty() {
            "cannot remove a locked working tree;".to_string()
        } else {
            format!("cannot remove a locked working tree, lock reason: {reason}")
        };
        return Err(git_error(format!("fatal: {head}\nuse 'remove -f -f' to override or unlock first"), 128));
    }
    let folder = PathBuf::from(&found.path);
    let present = std::fs::symlink_metadata(&folder).is_ok();
    if present {
        validate(&ctx, found, location, &folder)?;
        // Git opens the folder as a directory: a link there is followed and what it points to is deleted
        if see(&folder) == Kind::Link {
            return Err(unsupported_error(
                REMOVE,
                format!(
                    "the folder of the worktree ('{}') is a link or junction; Git would delete what it points to, and \
                     this engine does not; nothing was changed",
                    found.path
                ),
            ));
        }
        if force == 0 {
            refuse_submodules(&found.admin, &folder, REMOVE)?;
            // a removal of ours that stopped halfway left the tracked files it deleted missing: they are not changes
            // of the person's, and the proof of the move and the look at the other files below still apply
            if !found.admin.join(MARKER).exists() {
                refuse_unclean(git, &folder, &arg)?;
            }
        }
    }
    step("worktree-remove:checked", false)?;
    if present {
        if force == 0 {
            remove_clean(git, &folder, &found.admin, earlier_attempt(&found.admin).as_deref())?;
        } else {
            remove_everything(&folder)?;
        }
        git.release_readers(location);
        step("worktree-remove:folder-gone", true)?;
    }
    remove_registration(git, location, &ctx, found)
}

/// Git's `validate_worktree` for a worktree whose folder is there: the `.git` file must be a file that points back to
/// the registration.
fn validate(ctx: &Context, found: &Registered, location: &RepositoryLocation, folder: &Path) -> Result<()> {
    let dotgit = format!("{}/.git", found.path);
    let fail =
        |detail: String| git_error(format!("fatal: validation failed, cannot remove working tree: {detail}"), 128);
    let file = folder.join(".git");
    match std::fs::symlink_metadata(&file) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(fail(format!("'{dotgit}' does not exist")));
        }
        Err(_) => return Err(fail(format!("'{dotgit}' is not a .git file, error code 1"))),
        Ok(meta) if !meta.is_file() => return Err(fail(format!("'{dotgit}' is not a .git file, error code 2"))),
        Ok(_) => {}
    }
    let bytes = std::fs::read(&file).map_err(|_| fail(format!("'{dotgit}' is not a .git file, error code 4")))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let Some(rest) = text.strip_prefix("gitdir: ") else {
        return Err(fail(format!("'{dotgit}' is not a .git file, error code 5")));
    };
    let target = rest.trim_end_matches(['\r', '\n']);
    if target.is_empty() {
        return Err(fail(format!("'{dotgit}' is not a .git file, error code 6")));
    }
    let target_path = if Path::new(target).is_absolute() { PathBuf::from(target) } else { folder.join(target) };
    if !target_path.join("HEAD").is_file() {
        return Err(fail(format!("'{dotgit}' is not a .git file, error code 7")));
    }
    if !crate::native_worktrees::same_place(&real_text(&target_path), &real_text(&found.admin), ctx.ignorecase) {
        let id = found.admin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // Git prints the registration relative to where it was started, which is the main checkout's own folder
        let main_folder = ctx.common.parent().map(real_text).unwrap_or_default();
        let started_in = location.command_directory();
        let shown = if crate::native_worktrees::same_place(&real_text(started_in), &main_folder, ctx.ignorecase) {
            format!(".git/worktrees/{id}")
        } else {
            format!("{}/worktrees/{id}", real_text(&ctx.common))
        };
        return Err(fail(format!("'{}' does not point back to '{shown}'", found.path)));
    }
    Ok(())
}

/// Git's `check_clean_worktree`: `git status --porcelain` says nothing (ignored files do not count).
fn refuse_unclean(git: &Git, folder: &Path, arg: &str) -> Result<()> {
    let opened = git.open(folder)?;
    let repo = Repository::open(folder).map_err(|e| native_write::fatal(&e))?;
    let config = repo.config().map_err(|e| native_write::fatal(&e))?;
    if config.get_string("status.showUntrackedFiles").is_ok_and(|value| value.eq_ignore_ascii_case("no")) {
        return Err(unsupported_error(
            REMOVE,
            "status.showUntrackedFiles is \"no\", so Git would not look for untracked files and would delete them with \
             the worktree; this engine does not; nothing was changed",
        ));
    }
    let status = git.status(&opened)?;
    if let Some(first) = status.unread.first() {
        return Err(unsupported_error(
            REMOVE,
            format!(
                "{} could not be read ({}), so the worktree may hold changes; nothing was changed",
                first.path, first.reason
            ),
        ));
    }
    if !status.changes.is_empty() {
        return Err(git_error(
            format!("fatal: '{arg}' contains modified or untracked files, use --force to delete it"),
            128,
        ));
    }
    Ok(())
}

// ----------------------------------------------------------------------------------------------- a clean worktree

/// What HEAD has, as removals: the proof of the move compares each file with the index and the index with HEAD.
fn head_files(repo: &Repository) -> Result<Vec<Change>> {
    let tree = match repo.head() {
        Ok(head) => head.peel_to_tree().map_err(|e| native_write::fatal(&e))?,
        Err(error) if matches!(error.code(), git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound) => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(native_write::fatal(&error)),
    };
    let mut out = Vec::new();
    let mut not_text = false;
    tree.walk(TreeWalkMode::PreOrder, |dir, entry| {
        if entry.kind() == Some(ObjectType::Tree) {
            return TreeWalkResult::Ok;
        }
        let name = entry.name_bytes();
        match (std::str::from_utf8(dir.as_bytes()), std::str::from_utf8(name)) {
            (Ok(dir), Ok(name)) => {
                let mode = entry.filemode() as u32;
                out.push(Change { path: format!("{dir}{name}"), old: Some((entry.id(), mode)), new: None });
            }
            _ => not_text = true,
        }
        TreeWalkResult::Ok
    })
    .map_err(|e| native_write::fatal(&e))?;
    if not_text {
        return Err(unsupported_error(
            REMOVE,
            "a path that is not valid UTF-8 text is in the worktree; this engine cannot look after such files; nothing was changed",
        ));
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The marker a removal of ours leaves in the registration once it has started to delete files: the next removal knows
/// that the tracked files that are missing were taken out by it, not by the person. It lists, one path a line, what the
/// ignore rules said was ignored (the rules are files of the worktree, which that removal may have deleted already).
const MARKER: &str = "sgd-removing";

/// The ignored paths an earlier removal of ours recorded, when there is one.
fn earlier_attempt(admin: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(admin.join(MARKER)).ok()?;
    Some(text.lines().map(str::to_string).collect())
}

fn remove_clean(git: &Git, folder: &Path, admin: &Path, earlier: Option<&[String]>) -> Result<()> {
    let resolved = native_write::resolved_folder(folder);
    // The worktree's own handle and index. No `index.lock` is taken: the worktree goes away, a lock left by a crash
    // would block the next removal, and the writer looks at every file once more before it removes it.
    let repo = Repository::open(&resolved).map_err(|e| native_write::fatal(&e))?;
    let mut index = repo.index().map_err(|e| native_write::fatal(&e))?;
    let opened = git.open(&resolved)?;
    let changes = head_files(&repo)?;
    let request = MoveRequest { git, location: &opened, operation: REMOVE, wording: WORDING, changes: &changes };
    let token = prove_move(&request, &repo, &index)?;
    // what is in the folder besides the tracked files, told apart before any file goes (the rules to ignore it are
    // tracked files themselves): ignored things are deleted afterwards, anything else is not ours to delete
    let plan = plan_leftovers(git, &opened, &resolved, &index, earlier)?;
    if !plan.untracked.is_empty() {
        return Err(git_error(
            format!(
                "fatal: '{}' contains modified or untracked files, use --force to delete it; nothing was changed ({})",
                folder.display(),
                list(&plan.untracked)
            ),
            128,
        ));
    }
    step("worktree-remove:proved", false)?;
    let recorded: String =
        plan.ignored.iter().filter(|path| !path.contains(['\n', '\r'])).map(|path| format!("{path}\n")).collect();
    std::fs::write(admin.join(MARKER), recorded).map_err(|e| nothing_changed(clean_os(&e)))?;
    git.release_readers(&opened);
    let applied = worktree_writer::apply(token, &mut index).map_err(|stopped| {
        if stopped.changed {
            partial_error(
                REMOVE,
                format!(
                    "{}. Some files of the worktree are gone (they were the committed ones); remove it again to finish.",
                    stopped.cause
                ),
            )
        } else {
            nothing_changed(stopped.cause)
        }
    })?;
    if !applied.notices.is_empty() {
        return Err(partial_error(
            REMOVE,
            format!(
                "Files that could not be removed: {}. The worktree was kept; close what holds them and remove it again.",
                applied.notices.join("; ")
            ),
        ));
    }
    // the index is not saved: the registration goes with it
    drop((index, repo));
    step("worktree-remove:files-gone", true)?;
    for path in &plan.ignored {
        delete_below(&resolved.join(path)).map_err(|e| {
            partial_error(REMOVE, format!("failed to delete '{path}': {}; the worktree was kept", clean_os(&e)))
        })?;
    }
    // the folders that are empty now, the deepest first
    let mut visited = plan.visited;
    visited.sort_by_key(|dir| std::cmp::Reverse(dir.len()));
    for dir in visited.iter().filter(|dir| !dir.is_empty()) {
        let at = resolved.join(dir);
        if see(&at) == Kind::Dir {
            let _ = std::fs::remove_dir(&at);
        }
    }
    step("worktree-remove:leftovers-gone", true)?;
    finish_folder(&resolved)
}

fn list(paths: &[String]) -> String {
    let first: Vec<&str> = paths.iter().take(5).map(String::as_str).collect();
    format!(
        "{}{}",
        first.join(", "),
        if paths.len() > 5 { format!(" and {} more", paths.len() - 5) } else { String::new() }
    )
}

/// What the folder holds besides the tracked files.
struct Leftovers {
    /// Ignored files and folders (top-most): deleted with the worktree.
    ignored: Vec<String>,
    /// Not tracked and not ignored (or not decidable): the person's, never deleted.
    untracked: Vec<String>,
    /// The folders looked into.
    visited: Vec<String>,
}

fn plan_leftovers(
    git: &Git,
    opened: &RepositoryLocation,
    folder: &Path,
    index: &git2::Index,
    earlier: Option<&[String]>,
) -> Result<Leftovers> {
    let mut files: std::collections::HashSet<String> = std::collections::HashSet::new();
    for entry in index.iter() {
        let path = String::from_utf8_lossy(&entry.path).into_owned();
        files.insert(path);
    }
    let unreadable = |dir: &str, error: &std::io::Error| {
        nothing_changed(format!("the folder '{dir}' could not be read ({})", clean_os(error)))
    };
    let mut plan = Leftovers { ignored: Vec::new(), untracked: Vec::new(), visited: Vec::new() };
    let mut level: Vec<String> = vec![String::new()];
    while !level.is_empty() {
        let mut children: Vec<(String, bool)> = Vec::new();
        for dir in &level {
            let at = if dir.is_empty() { folder.to_path_buf() } else { folder.join(dir) };
            plan.visited.push(dir.clone());
            for entry in std::fs::read_dir(&at).map_err(|e| unreadable(dir, &e))? {
                let entry = entry.map_err(|e| unreadable(dir, &e))?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if dir.is_empty() && name == ".git" {
                    continue;
                }
                let relative = if dir.is_empty() { name } else { format!("{dir}/{name}") };
                if files.contains(&relative) && see(&at.join(entry.file_name())) != Kind::Dir {
                    continue; // tracked: the writer's
                }
                let is_dir = see(&at.join(entry.file_name())) == Kind::Dir;
                children.push((relative, is_dir));
            }
        }
        if children.is_empty() {
            break;
        }
        let asked: Vec<String> =
            children.iter().map(|(path, is_dir)| if *is_dir { format!("{path}/") } else { path.clone() }).collect();
        let refs: Vec<&str> = asked.iter().map(String::as_str).collect();
        // a removal of ours that stopped halfway recorded what was ignored; the rules are not to be read from the
        // folder any more
        let answers = match earlier {
            Some(known) => children
                .iter()
                .map(|(path, _)| if known.contains(path) { IgnoreAnswer::Ignored } else { IgnoreAnswer::NotIgnored })
                .collect(),
            None => git.paths_ignored(opened, &refs),
        };
        level = Vec::new();
        for ((path, is_dir), answer) in children.into_iter().zip(answers) {
            match answer {
                IgnoreAnswer::Ignored => plan.ignored.push(path),
                _ if is_dir => level.push(path),
                _ => plan.untracked.push(path),
            }
        }
    }
    Ok(plan)
}

/// Deletes one name below the worktree: a link as a link, a folder with everything in it (std's recursive delete
/// does not follow links either), a file after clearing a read-only mark.
fn delete_below(path: &Path) -> std::io::Result<()> {
    match see(path) {
        Kind::Missing => Ok(()),
        Kind::Link => std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path)),
        Kind::Dir => std::fs::remove_dir_all(path),
        Kind::File | Kind::Unreadable => std::fs::remove_file(path).or_else(|first| {
            let mut permissions = std::fs::metadata(path)?.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            std::fs::set_permissions(path, permissions)?;
            std::fs::remove_file(path).map_err(|_| first)
        }),
    }
}

/// The `.git` file last, then the folder, which must be empty by now.
fn finish_folder(folder: &Path) -> Result<()> {
    let leftover = std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name != ".git")
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if !leftover.is_empty() {
        return Err(partial_error(
            REMOVE,
            format!(
                "These are not ignored and were kept: {}. The worktree stays registered; look at them, then remove it again.",
                list(&leftover)
            ),
        ));
    }
    delete_below(&folder.join(".git")).map_err(|e| {
        partial_error(REMOVE, format!("failed to delete '.git': {}; the worktree was kept", clean_os(&e)))
    })?;
    std::fs::remove_dir(folder).map_err(|e| {
        partial_error(
            REMOVE,
            format!("failed to delete '{}': {}; the worktree was kept", folder.display(), clean_os(&e)),
        )
    })
}

// -------------------------------------------------------------------------------------------------- with --force

/// Everything in the folder, then the folder: the user asked for it. Links are removed as links. The `.git` file is
/// the last file to go, so that a stop leaves a worktree that is still registered and can be removed again.
fn remove_everything(folder: &Path) -> Result<()> {
    let resolved = native_write::resolved_folder(folder);
    let mut failed: Vec<String> = Vec::new();
    let entries = std::fs::read_dir(&resolved)
        .map_err(|e| nothing_changed(format!("failed to delete '{}': {}", folder.display(), clean_os(&e))))?;
    step("worktree-remove:contents", false)?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        if let Err(error) = delete_below(&resolved.join(&name)) {
            failed.push(format!("'{}' ({})", name.to_string_lossy(), clean_os(&error)));
        }
    }
    if !failed.is_empty() {
        return Err(partial_error(
            REMOVE,
            format!(
                "failed to delete {}. The worktree was kept; remove it again after closing what holds them.",
                list(&failed)
            ),
        ));
    }
    step("worktree-remove:contents-gone", true)?;
    finish_folder(&resolved)
}

// ------------------------------------------------------------------------------------------- the registration

/// `delete_git_dir` and `delete_worktrees_dir_if_empty`. A reader of ours may still hold a file in the entry for a
/// moment (Windows): another try after a short wait, about two seconds at most.
fn remove_registration(git: &Git, location: &RepositoryLocation, ctx: &Context, found: &Registered) -> Result<()> {
    step("worktree-remove:registration", true)?;
    let mut last: Option<std::io::Error> = None;
    for attempt in 0..10 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        git.release_readers(location);
        match std::fs::remove_dir_all(&found.admin) {
            Ok(()) => {
                last = None;
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                last = None;
                break;
            }
            Err(error) => last = Some(error),
        }
    }
    if let Some(error) = last {
        return Err(partial_error(
            REMOVE,
            format!(
                "The worktree's folder is gone, but its registration '{}' could not be deleted ({}). Remove the worktree \
                 again, or prune.",
                found.admin.display(),
                clean_os(&error)
            ),
        ));
    }
    let worktrees = ctx.common.join("worktrees");
    if std::fs::read_dir(&worktrees).is_ok_and(|mut entries| entries.next().is_none()) {
        let _ = std::fs::remove_dir(&worktrees);
    }
    Ok(())
}
