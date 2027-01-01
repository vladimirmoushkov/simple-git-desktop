//! `git worktree remove` without Git: the refusals Git gives (not a worktree, the main one, a locked one, a folder that
//! is not what the registration says, populated submodules, a worktree with changes), then the removal of the
//! worktree's folder and of its registration under `<common>/worktrees/<id>`.
//!
//! **Without `--force`** the worktree is clean (the engine's own status says so; ignored files do not count, as in
//! Git), and the tracked files go through the guard and the writer of a move
//! ([`prove_move`](crate::native_write::worktree_guard::prove_move) and
//! [`apply`](crate::native_write::worktree_writer::apply)): every file is proven to hold what HEAD and the index
//! have before it is removed, so nothing but committed content is deleted by that part. What else is in the folder is
//! told apart *before* anything is deleted: ignored files and folders (by the rules as they are read now, while the
//! tracked `.gitignore` files are still there) and anything else, which is the person's and stops the removal.
//!
//! **The order is the ignored files first, then the tracked ones.** A stop in the first part leaves every committed
//! file where it was, so the worktree is as clean as before and a second removal makes the same checks as the first;
//! nothing has to be remembered. Only a stop after the committed files started to go leaves a worktree that looks as
//! if the person had deleted them. For that case the registration keeps a marker (`sgd-removing`) with the id of HEAD
//! and of the index file as they were. While both are unchanged the missing committed files are known to be ours (the
//! guard still proves every file that is there, and nothing that no rule ignores is ever deleted). A commit, a staged
//! change, `git add`, a checkout that rewrites the index: anything that changes HEAD or the index drops the marker and
//! the whole check is made again.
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

use crate::errors::{git_error, unsupported_error};
use crate::lfs::only_here::{self, Folder, Looking};
use crate::links::is_link;
use crate::model::{RepositoryLocation, Worktree};
use crate::native_ignore::IgnoreAnswer;
use crate::native_worktrees::{
    Context, Registered, at_work_in, clean_os, context, find, lock_reason, real_text, refuse_submodules,
};
use crate::native_write::checkout_guards::Change;
use crate::native_write::worktree_guard::{MoveRequest, Wording, prove_move_beside};
use crate::native_write::worktree_writer::{self, Token};
use crate::native_write::{self, failpoint, partial_error};
use crate::object_id::Format;
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{ObjectType, Oid, Repository, TreeWalkMode, TreeWalkResult};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const REMOVE: &str = "remove a worktree";
/// For "The attempt to ... stopped halfway."
const REMOVAL: &str = "remove the worktree";

/// The shared words of a removal, with advice that a person can follow for every kind of change: the editor of a file
/// that Git was told not to look at (assume-unchanged, skip-worktree) is not found by a commit or a stash.
const WORDING: Wording = Wording {
    keep_advice: "Please restore these files (or commit or stash them; for a file marked assume-unchanged or \
                  skip-worktree, tell Git to look at it again) before you remove the worktree.",
    ..Wording::REMOVE_WORKTREE
};

/// What the disk has at a path, looked at without following a link or a junction.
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
        Err(error) if crate::not_there::is_absent(&error) => Kind::Missing,
        Err(_) => Kind::Unreadable,
        Ok(meta) if is_link(&meta) => Kind::Link,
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
            REMOVAL,
            format!("{error}. Some files of the worktree are gone. Delete the worktree again to finish."),
        )),
        Err(error) => Err(nothing_changed(error)),
    }
}

/// `git worktree remove [-f [-f]] -- <worktree>`, run from `location` (a checkout other than the worktree itself).
pub(crate) fn remove(
    git: &Git,
    location: &RepositoryLocation,
    worktree: &Worktree,
    force: u8,
    cancel: &Cancel,
) -> Result<()> {
    let ctx = context(git, location, REMOVE)?;
    let arg = worktree.path.to_string_lossy().into_owned();
    let all = crate::native_worktrees::registered(&ctx);
    let Some(found) = find(&ctx, &all, &arg)? else {
        return Err(git_error(format!("fatal: '{arg}' is not a working tree"), 128));
    };
    if found.main {
        return Err(git_error(format!("fatal: '{arg}' is a main working tree"), 128));
    }
    if force < 2
        && let Some(reason) = lock_reason(&found.admin)?
    {
        let head = if reason.is_empty() {
            "cannot remove a locked working tree;".to_string()
        } else {
            format!("cannot remove a locked working tree, lock reason: {reason}")
        };
        return Err(git_error(format!("fatal: {head}\nuse 'remove -f -f' to override or unlock first"), 128));
    }
    let folder = PathBuf::from(&found.path);
    // only "not found" means the folder is gone: a folder that cannot be looked at may hold anything
    let present = match see(&folder) {
        Kind::Missing => false,
        Kind::Unreadable => {
            return Err(nothing_changed(format!(
                "the folder of the worktree ('{}') could not be looked at",
                found.path
            )));
        }
        _ => true,
    };
    let mut at_work = None;
    if present {
        validate(&ctx, found, location, &folder)?;
        at_work = at_work_in(&ctx, &found.admin);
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
        // (what makes the checkout unclean too is said with Git's words and these)
        if force == 0
            && let Some(merge) = native_write::interrupted_merge::at_stake_in(&folder)
        {
            return Err(git_error(
                format!(
                    "fatal: '{arg}' has an interrupted merge, which would be lost, use --force to delete it\n{merge}"
                ),
                128,
            ));
        }
        if force == 0 {
            refuse_submodules(&found.admin, &folder, git.format_for(location)?, REMOVE)?;
        }
    }
    // (Git lets them go with the registration when the folder is missing. With `--force` and the folder there the caller says
    // that the submodules go too)
    let submodules_go = present && force > 0;
    if !submodules_go && let Some(reason) = native_write::kept_modules::counted_reason(&found.admin, cancel)? {
        return Err(unsupported_error(REMOVE, format!("{reason}. Nothing was changed")));
    }
    step("worktree-remove:checked", false)?;
    if present {
        if force == 0 {
            // a removal of ours that stopped halfway left the tracked files it deleted missing: they are not changes
            // of the person's, and the proof of the move and the look at the other files still apply, but only while
            // HEAD and the entries of the index are as that removal left them
            let trusted = marker_is_current(&found.admin, &folder, true);
            remove_clean(git, &folder, &found.admin, &arg, trusted)?;
        } else {
            remove_everything(&folder)?;
        }
        git.release_readers(location);
        step("worktree-remove:folder-gone", true)?;
    }
    drop(at_work);
    remove_registration(git, location, &ctx, found, submodules_go)
}

/// What Git checks of a worktree whose folder is there: the `.git` file must be a file that points back to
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
        // a folder is code 10 in Git 2.56 (earlier Git said 2 for it: the newest Git is followed)
        Ok(meta) if meta.is_dir() => return Err(fail(format!("'{dotgit}' is not a .git file, error code 10"))),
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
    if !crate::native_worktrees::is_the_place(&real_text(&target_path), &real_text(&found.admin), ctx.ignorecase) {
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

/// Git removes a worktree without `--force` only when `git status --porcelain` says nothing there (ignored files do not
/// count).
fn refuse_unclean(git: &Git, folder: &Path, arg: &str) -> Result<()> {
    let opened = git.open(folder)?;
    // The app's status lists untracked files whatever `status.showUntrackedFiles` says (Git would not look for them
    // and would delete them). Either way this engine looks at every file of the folder itself before it deletes one
    // (`plan_leftovers`) and stops when there is one that no rule ignores.
    let status = git.status(&opened)?;
    // an ignored link or junction is not read through; it is removed as a link and never followed
    let unread = status.unread.iter().find(|entry| !is_ignored_link(git, &opened, folder, &entry.path));
    if let Some(first) = unread {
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
            format!(
                "fatal: '{arg}' contains modified or untracked files, use --force to delete it\nNothing was deleted."
            ),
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

/// The marker a removal of ours leaves in the registration right before it deletes the first committed file: the next
/// removal knows that the tracked files that are missing were taken out by it, not by the person, **as long as HEAD and
/// the index file are what they were then**. It holds those two ids and nothing else (no list of what to delete: what
/// is deleted besides the committed files is decided again, by the rules as they are read at that time).
const MARKER: &str = "sgd-removing";

/// What the marker says about the worktree: the id of HEAD, and a hash of what the index *means*: for each entry its
/// path, stage, mode, id and the assume-unchanged, skip-worktree and intent-to-add flags. Stat data and extensions
/// are left out, so a rewrite of the index that changes no entry (a stat refresh, the untracked cache of
/// `core.untrackedCache`) keeps the marker, and any staging drops it. `None` when HEAD cannot be told.
fn marker_state(repo: &Repository, index: &git2::Index) -> Option<String> {
    let head = match repo.head() {
        Ok(head) => head.target()?.to_string(),
        Err(error) if matches!(error.code(), git2::ErrorCode::UnbornBranch) => "unborn".to_string(),
        Err(_) => return None,
    };
    let entries = entries_hash(index, Format::of(repo).ok()?)?;
    // whose registration and folder: a marker copied into another worktree's registration is not trusted there
    let admin = repo.path().file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
    let folder = repo
        .workdir()
        .map(|dir| dir.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase())
        .unwrap_or_default();
    Some(format!("sgd-removing 3\nregistration {admin}\nfolder {folder}\nhead {head}\nentries {entries}\n"))
}

/// A hash of what the index means: for each entry its path, stage, mode, id and flags, never stat data or extensions.
fn entries_hash(index: &git2::Index, ids: Format) -> Option<Oid> {
    let mut bytes: Vec<u8> = Vec::new();
    for entry in index.iter() {
        bytes.extend_from_slice(&entry.path);
        bytes.push(0);
        let stage = (entry.flags >> 12) & 3;
        let assume_valid = entry.flags & 0x8000 != 0;
        let extended = entry.flags_extended & (0x4000 | 0x2000);
        bytes.extend_from_slice(format!("{stage} {} {assume_valid} {extended} ", entry.mode).as_bytes());
        bytes.extend_from_slice(entry.id.as_bytes());
        bytes.push(b'\n');
    }
    ids.hash(ObjectType::Blob, &bytes).ok()
}

/// The marker of a registration whose folder is gone (a removal that stopped after the folder was deleted): the
/// registration's own name, HEAD and index must still be what the marker says. The folder's name is not compared.
fn marker_matches_missing_folder(ctx: &crate::native_worktrees::Context, admin: &Path) -> bool {
    let head = match crate::ref_store::head_text(admin) {
        Ok(head) => match head.trim().strip_prefix("ref: ") {
            Some(reference) => match ctx.repo.find_reference(reference).ok().and_then(|r| r.target()) {
                Some(id) => id.to_string(),
                None => "unborn".to_string(),
            },
            None => head.trim().to_string(),
        },
        Err(_) => return false,
    };
    Format::of(&ctx.repo).is_ok_and(|ids| marker_matches_gone(admin, &head, ids))
}

/// [`marker_matches_missing_folder`] with HEAD's id already read (the id, or any text of zeros or "unborn" for a branch
/// that has no commit): what the worktree list calls for each Missing row, on its worker. The format is the main
/// repository's, because the worktree itself is gone.
pub(crate) fn marker_matches_gone(admin: &Path, head_id: &str, ids: Format) -> bool {
    let Ok(text) = std::fs::read_to_string(admin.join(MARKER)) else { return false };
    let name = admin.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
    let head = if head_id.chars().all(|c| c == '0') { "unborn" } else { head_id };
    let index = match ids.open_index(&admin.join("index")) {
        Ok(index) => index,
        Err(_) if !admin.join("index").exists() => match ids.new_index() {
            Ok(index) => index,
            Err(_) => return false,
        },
        Err(_) => return false,
    };
    let Some(entries) = entries_hash(&index, ids) else { return false };
    let wanted = [format!("registration {name}"), format!("head {head}"), format!("entries {entries}")];
    wanted.iter().all(|line| text.lines().any(|have| have == line))
}

/// The marker as the registration's index file says it now (the file is read; the repository's cached index is not
/// asked, which another program may have changed).
fn marker_state_of_disk(repo: &Repository) -> Option<String> {
    let path = repo.path().join("index");
    let ids = Format::of(repo).ok()?;
    let index = match ids.open_index(&path) {
        Ok(index) => index,
        Err(_) if !path.exists() => ids.new_index().ok()?,
        Err(_) => return None,
    };
    marker_state(repo, &index)
}

/// Whether the registration's marker describes the worktree as it is now. With `drop_stale` a marker that does not is
/// deleted: the person went on working in the worktree, and the removal makes the whole check as the first one did.
fn marker_is_current(admin: &Path, folder: &Path, drop_stale: bool) -> bool {
    let marker = admin.join(MARKER);
    let Ok(text) = std::fs::read_to_string(&marker) else { return false };
    let current = Repository::open(folder).ok().and_then(|repo| marker_state_of_disk(&repo));
    if current.as_deref() == Some(text.as_str()) {
        return true;
    }
    if drop_stale {
        let _ = std::fs::remove_file(&marker);
    }
    false
}

/// Whether a removal of ours stopped halfway in the worktree at `worktree` and has left its marker, and HEAD and the
/// index are still as that removal left them: the committed files that are missing are the removal's own, not changes
/// of the person's. The app asks it before it refuses to delete a worktree that "has uncommitted changes".
pub(crate) fn removal_pending(git: &Git, location: &RepositoryLocation, worktree: &Worktree) -> bool {
    let Ok(ctx) = context(git, location, REMOVE) else { return false };
    let all = crate::native_worktrees::registered(&ctx);
    let arg = worktree.path.to_string_lossy().into_owned();
    let Ok(Some(found)) = find(&ctx, &all, &arg) else { return false };
    if found.main {
        return false;
    }
    match see(Path::new(&found.path)) {
        Kind::Dir => marker_is_current(&found.admin, Path::new(&found.path), false),
        Kind::Missing => marker_matches_missing_folder(&ctx, &found.admin),
        _ => false,
    }
}

/// Whether `path` is a link or junction that the rules ignore, as a file or as a folder: it is removed as a link,
/// never followed, so what it points to is not touched.
fn is_ignored_link(git: &Git, opened: &RepositoryLocation, folder: &Path, path: &str) -> bool {
    if see(&folder.join(path)) != Kind::Link {
        return false;
    }
    let folder_form = format!("{path}/");
    let answers = git.paths_ignored(opened, &[path, &folder_form]);
    answers.contains(&IgnoreAnswer::Ignored)
}

/// Whether the cheap look is enough to say that nothing of the person's is in the tracked files: the proof of the move
/// has passed (every file that is there holds what the index says, the index holds what HEAD has), its own look at the
/// disk found every committed file there as a file or a link, and the index has exactly HEAD's paths, all merged, none
/// intent-to-add and none marked as outside a sparse checkout. Anything else (a missing file, one outside that is there all
/// the same, a submodule folder, a staged new file) is left to the status, whose words are Git's. The writer looks at each
/// file once more before it deletes it.
fn tracked_files_are_whole(token: &Token, index: &git2::Index, changes: &[Change]) -> bool {
    if index.len() != changes.len() || token.files_seen() != changes.len() {
        return false;
    }
    let wanted: std::collections::HashSet<&str> = changes.iter().map(|change| change.path.as_str()).collect();
    index.iter().all(|entry| {
        entry.flags & 0x3000 == 0
            && entry.flags_extended & 0x2000 == 0
            // (the proof says "changed" of such a file, but not when its times are the entry's: no answer may hang on that)
            && entry.flags_extended & 0x4000 == 0
            && std::str::from_utf8(&entry.path).is_ok_and(|path| wanted.contains(path))
    })
}

/// The guard's refusal of a file that holds something else than the index says (as opposed to a failure to read): its
/// one sentence for changes (`Wording::whole_folder`), which names the resolved folder where Git names the argument.
fn is_changes_refusal(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<crate::errors::GitError>()
        .is_some_and(|e| e.exit_code == 128 && e.message.contains("contains modified or untracked files"))
}

fn remove_clean(git: &Git, folder: &Path, admin: &Path, arg: &str, trusted: bool) -> Result<()> {
    let resolved = native_write::resolved_folder(folder);
    let identity = identity_of(&resolved)?;
    // The worktree's own handle and index. No `index.lock` is taken: the worktree goes away, a lock left by a crash
    // would block the next removal, and the writer looks at every file once more before it removes it.
    let repo = Repository::open(&resolved).map_err(|e| native_write::fatal(&e))?;
    let mut index = repo.index().map_err(|e| native_write::fatal(&e))?;
    let opened = git.open(&resolved)?;
    // Git's check is `git status --porcelain`. The proof looks at every tracked file already, so the status (which looks at
    // them all once more) is asked only when the cheap look at the proof's result does not settle it, and when the
    // proof refuses, so that the person reads Git's words for it.
    // What else is in the folder is looked for at the same time (it only reads). The tracked names are those of the index
    // that is proved; what the plan found is looked at again right before it is deleted.
    // The blobs of that index are asked for at the same time, from the start: for 10,000 of them this takes longer than the
    // proof. Both threads have ended before anything is refused or deleted.
    let fold = repo.config().ok().and_then(|config| config.get_bool("core.ignorecase").ok()).unwrap_or(false);
    let tracked: Vec<Vec<u8>> = index.iter().map(|entry| entry.path).collect();
    let composes = repo.config().is_ok_and(|config| crate::same_names::composes(&config));
    let plan_it = || plan_leftovers(git, &opened, &resolved, &tracked, fold, composes);
    let (objects, files) = (native_write::Objects::of(&repo), only_here::tracked(&index));
    let look = || only_here::ask(&objects, &files);
    let (changes, plan, proof, blobs) = std::thread::scope(|scope| {
        let looking = Looking::begin(scope, &look);
        let planning = std::thread::Builder::new().spawn_scoped(scope, plan_it);
        let changes = head_files(&repo)?;
        let proof = {
            let request = MoveRequest {
                git,
                location: &opened,
                operation: REMOVE,
                wording: WORDING,
                changes: &changes,
                reading: crate::lfs::store::Reading::new(&crate::Cancel::new()),
            };
            let may_be = || looking.found().as_ref().ok().map(only_here::Blobs::may_be_pointers);
            prove_move_beside(&request, &repo, &index, &may_be)
        };
        let plan = match planning {
            Ok(planning) => planning.join().unwrap_or_else(|_| Err(nothing_changed("the look at the folder stopped"))),
            // (no thread to be had)
            Err(_) => plan_it(),
        };
        Ok::<_, anyhow::Error>((changes, plan, proof, looking.end()))
    })?;
    if !trusted && !proof.as_ref().is_ok_and(|token| tracked_files_are_whole(token, &index, &changes)) {
        refuse_unclean(git, folder, arg)?;
    }
    let token = match proof {
        Ok(token) => token,
        // With the marker the status was not asked: a file the proof refuses is what Git's status would have named,
        // so the person reads Git's words for it, and Git's exit code
        Err(error) if trusted && is_changes_refusal(&error) => {
            return Err(git_error(
                format!(
                    "fatal: '{arg}' contains modified or untracked files, use --force to delete it\nNothing was deleted."
                ),
                128,
            ));
        }
        Err(error) => return Err(error),
    };
    // (Git lets them go: they are unchanged)
    let told = |why: String| unsupported_error(REMOVE.to_string(), format!("{why}; nothing was changed"));
    // (the proof's look says which files are there: the others are not deleted, whatever comes in their place)
    let there = token.those_seen();
    let only = blobs
        .and_then(|blobs| blobs.of_those_there(&objects, |path| there.contains(path)))
        .and_then(|pointers| {
            only_here::only_here(&opened, Folder::at(&resolved), &resolved, pointers, &HashSet::new(), false)
        })
        .map_err(told)?;
    if let Some(first) = only.first() {
        return Err(told(format!(
            "the content of {} is only in this folder, not in the repository's Git LFS store ({first})",
            if only.len() == 1 { "1 Git LFS file".to_string() } else { format!("{} Git LFS files", only.len()) }
        )));
    }
    step("worktree-remove:guarded", false)?;
    // what is in the folder besides the tracked files, told apart before any file goes (the rules to ignore it are
    // tracked files themselves): ignored things are deleted first, anything else is not ours to delete
    let plan = plan?;
    if !plan.untracked.is_empty() {
        // Git's words (nothing was deleted yet); the first of the files is in the log for whoever needs it
        log::debug!("worktree removal refused, not ignored: {}", list(&plan.untracked));
        return Err(git_error(
            format!(
                "fatal: '{arg}' contains modified or untracked files, use --force to delete it\nNothing was deleted."
            ),
            128,
        ));
    }
    step("worktree-remove:proved", false)?;
    git.release_readers(&opened);
    // The ignored files go first. A stop here leaves every committed file where it was: the worktree is as clean as it
    // was, and a second removal checks it all again.
    let ignored_gone = !plan.ignored.is_empty();
    // the folder is still the one that was proved: a link put under its name since would make the deletes below reach
    // another folder
    if !is_same_folder(&resolved, &identity) {
        return Err(nothing_changed(
            "the folder of the worktree was replaced by another one while it was being looked at",
        ));
    }
    refuse_changed_leftovers(git, &opened, &resolved, &plan.ignored)?;
    let ignored: Vec<PathBuf> = plan.ignored.into_iter().map(|ignored| ignored.path).collect();
    // through the writer's removal of untracked paths: the folder that holds each one is looked at again right before
    // the delete, a link goes as a link, and what is held or changed is named and kept
    let removal = native_write::remove_untracked_in(&resolved, &ignored, Some(&identity.0));
    if !removal.notices.is_empty() {
        let already = if removal.removed.is_empty() {
            String::new()
        } else {
            format!(" {} of the ignored paths were already removed before this stopped.", removal.removed.len())
        };
        return Err(partial_error(
            REMOVAL,
            format!(
                "Not every ignored file could be removed: {}.{already} The committed files are untouched and the worktree \
                 was kept; if another program holds these, close it, then delete the worktree again.",
                removal.notices.join("; ")
            ),
        ));
    }
    step("worktree-remove:ignored-gone", ignored_gone)?;
    // the state of the index that was proved (the copy loaded at the start, not a fresh read of the file)
    let state = marker_state(&repo, &index).ok_or_else(|| {
        let cause = "HEAD or the index file could not be read";
        if ignored_gone {
            partial_error(REMOVAL, format!("{cause}; the ignored files are gone, the rest is untouched"))
        } else {
            nothing_changed(cause)
        }
    })?;
    crate::written::write(admin.join(MARKER), state).map_err(|e| {
        let cause = clean_os(&e);
        if ignored_gone {
            partial_error(REMOVAL, format!("{cause}; the ignored files are gone, the rest is untouched"))
        } else {
            nothing_changed(cause)
        }
    })?;
    if !is_same_folder(&resolved, &identity) {
        return Err(if ignored_gone {
            replaced_folder()
        } else {
            nothing_changed("the folder of the worktree was replaced by another one while it was being removed")
        });
    }
    let applied = worktree_writer::apply(token.without_the_index(), &repo, &mut index).map_err(|stopped| {
        if stopped.changed {
            partial_error(
                REMOVAL,
                format!(
                    "{}. The ignored files and some of the committed ones are gone; the others are still there. Delete the \
                     worktree again to finish.",
                    stopped.cause
                ),
            )
        } else if ignored_gone {
            partial_error(
                REMOVAL,
                format!(
                    "{}. The ignored files are gone, the committed ones are untouched. Delete the worktree again to finish.",
                    stopped.cause
                ),
            )
        } else {
            stopped.unchanged(nothing_changed(&stopped.cause))
        }
    })?;
    if !applied.notices.is_empty() {
        return Err(partial_error(
            REMOVAL,
            format!(
                "The ignored files and the other committed files of the worktree are gone. Kept as they are: {}. The \
                 worktree stays registered; if another program holds a file, close it, or if the file changed, \
                 restore it, then delete the worktree again to finish.",
                applied.notices.join("; ")
            ),
        ));
    }
    // (the index was left as it was: it goes with the registration)
    drop((index, repo));
    step("worktree-remove:files-gone", true)?;
    // the folders that are empty now, the deepest first
    let mut visited = plan.visited;
    visited.sort_by_key(|dir| std::cmp::Reverse(dir.as_os_str().len()));
    for dir in visited.iter().filter(|dir| !dir.as_os_str().is_empty()) {
        // (the writer took away most of them with their last file)
        if see(&resolved.join(dir)) == Kind::Missing {
            continue;
        }
        // the folder of the worktree is still the one the removal began with: nothing is deleted through a link that
        // took its place
        if !is_same_folder(&resolved, &identity) {
            return Err(replaced_folder());
        }
        let at = resolved.join(dir);
        if see(&at) == Kind::Dir {
            let _ = std::fs::remove_dir(&at);
        }
    }
    step("worktree-remove:leftovers-gone", true)?;
    finish_folder(&resolved, &identity)
}

/// What a folder is, without following a link: the volume and the file id the system gives it (`FILE_ID_INFO` on
/// Windows, device and inode elsewhere), so that another folder (a junction or a folder that took its place, a copy
/// that carries the same times) is told from it.
struct Identity(String);

fn identity_of(folder: &Path) -> Result<Identity> {
    native_write::lock_owner::file_identity(folder).map(Identity).ok_or_else(|| {
        nothing_changed(format!(
            "the identity of the folder '{}' could not be read, so it could not be told from another one",
            folder.display()
        ))
    })
}

fn is_same_folder(folder: &Path, identity: &Identity) -> bool {
    see(folder) == Kind::Dir && native_write::lock_owner::file_identity(folder).as_deref() == Some(identity.0.as_str())
}

fn replaced_folder() -> anyhow::Error {
    partial_error(
        REMOVAL,
        "The folder of the worktree was replaced by another one while it was being removed, so nothing more was \
         deleted in it. What was deleted before this was noticed is gone, and a file of the same name in the folder \
         that took its place may be among it. The worktree stays registered; look at the folder, then delete the \
         worktree again.",
    )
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
    /// Ignored files and folders (top-most, never a folder that holds a tracked file): deleted with the worktree.
    ignored: Vec<Ignored>,
    /// Not tracked and not ignored (or not decidable), as shown: the person's, never deleted.
    untracked: Vec<String>,
    /// The folders looked into.
    visited: Vec<PathBuf>,
}

struct Ignored {
    /// As its folder lists it.
    path: PathBuf,
    /// As it counts for the rules (`same_names::listed`).
    counts: Vec<u8>,
    kind: Kind,
}

/// A path as it counts for Git (`same_names::listed`), and as the folders list it: a removal wants that spelling.
type Names = (Vec<u8>, Vec<u8>);

/// Either answer is "ignored": for a link, whether a rule for files or one for folders names it.
fn either(first: IgnoreAnswer, second: IgnoreAnswer) -> IgnoreAnswer {
    match (first, second) {
        (IgnoreAnswer::Ignored, _) | (_, IgnoreAnswer::Ignored) => IgnoreAnswer::Ignored,
        (IgnoreAnswer::CannotTell(reason), _) | (_, IgnoreAnswer::CannotTell(reason)) => {
            IgnoreAnswer::CannotTell(reason)
        }
        _ => IgnoreAnswer::NotIgnored,
    }
}

/// The second look at what the plan would delete as ignored, right before the delete: each path must still be the kind of
/// thing it was (a file that became a folder may hold anything) and still be ignored by the rules as they are now. One
/// that is gone is no reason to stop.
fn refuse_changed_leftovers(git: &Git, opened: &RepositoryLocation, folder: &Path, ignored: &[Ignored]) -> Result<()> {
    if ignored.is_empty() {
        return Ok(());
    }
    let mut there: Vec<(&Path, Kind)> = Vec::new();
    let mut asked: Vec<Vec<u8>> = Vec::new();
    for Ignored { path, counts, kind } in ignored {
        let now = see(&folder.join(path));
        if now == Kind::Missing {
            continue;
        }
        if now != *kind {
            return Err(nothing_changed(format!(
                "'{}' was replaced by something else while the worktree was being looked at",
                path.display()
            )));
        }
        // as the plan asks: a folder as a folder, a link as a file and as a folder
        let as_folder = [counts.as_slice(), b"/"].concat();
        asked.push(if now == Kind::Dir { as_folder.clone() } else { counts.clone() });
        asked.push(as_folder);
        there.push((path, now));
    }
    let answers = git.paths_ignored_bytes(opened, &asked);
    for ((path, kind), answer) in there.iter().zip(answers.chunks(2)) {
        let still = answer[0] == IgnoreAnswer::Ignored || (*kind == Kind::Link && answer[1] == IgnoreAnswer::Ignored);
        if !still {
            return Err(nothing_changed(format!(
                "'{}' is not ignored any more: a rule changed while the worktree was being looked at",
                path.display()
            )));
        }
    }
    Ok(())
}

/// The names are bytes, as Git has them: a name that is not text is a file like any other. `tracked`: the paths of the
/// index that is proved.
fn plan_leftovers(
    git: &Git,
    opened: &RepositoryLocation,
    folder: &Path,
    tracked: &[Vec<u8>],
    fold: bool,
    composes: bool,
) -> Result<Leftovers> {
    // with `core.ignorecase` a name on the disk that differs from the index's only in capitals is that file
    let folded = |path: &[u8]| if fold { path.to_ascii_lowercase() } else { path.to_vec() };
    let mut files: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
    // the folders that hold a tracked file: an ignored one among them is not deleted whole (the writer takes its
    // committed files out, after they are proven) but looked into
    let mut holding: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
    for path in tracked {
        for (at, _) in path.iter().enumerate().filter(|(_, byte)| **byte == b'/') {
            holding.insert(folded(&path[..at]));
        }
        files.insert(folded(path));
    }
    let shown = |path: &[u8]| String::from_utf8_lossy(path).into_owned();
    let unreadable = |dir: &[u8], error: &std::io::Error| {
        nothing_changed(format!("the folder '{}' could not be read ({})", shown(dir), clean_os(error)))
    };
    let path_of = |path: &[u8]| {
        crate::paths::from_bytes(path).ok_or_else(|| nothing_changed(format!("'{}' is not a path here", shown(path))))
    };
    let mut plan = Leftovers { ignored: Vec::new(), untracked: Vec::new(), visited: Vec::new() };
    let mut level: Vec<Names> = vec![Default::default()];
    while !level.is_empty() {
        let mut children: Vec<(Names, Kind)> = Vec::new();
        for (dir, listed_dir) in &level {
            let relative = path_of(listed_dir)?;
            let at = if dir.is_empty() { folder.to_path_buf() } else { folder.join(&relative) };
            plan.visited.push(relative);
            for entry in std::fs::read_dir(&at).map_err(|e| unreadable(dir, &e))? {
                let entry = entry.map_err(|e| unreadable(dir, &e))?;
                if dir.is_empty() && entry.file_name() == ".git" {
                    continue;
                }
                let Some(name) = crate::paths::name_bytes(&entry.file_name()) else {
                    plan.untracked.push(entry.file_name().to_string_lossy().into_owned());
                    continue;
                };
                let below = |dir: &[u8], name: &[u8]| match dir.is_empty() {
                    true => name.to_vec(),
                    false => [dir, name].join(&b'/'),
                };
                let relative = match std::str::from_utf8(&name) {
                    Ok(text) => below(dir, crate::same_names::listed(&at, text, composes).as_bytes()),
                    Err(_) => below(dir, &name),
                };
                let tracked = files.contains(&folded(&relative));
                // tracked: the writer's (for a plain file the listing itself says that it is no folder)
                if tracked && entry.file_type().is_ok_and(|kind| kind.is_file()) {
                    continue;
                }
                let kind = see(&at.join(entry.file_name()));
                if tracked && kind != Kind::Dir {
                    continue;
                }
                children.push(((relative, below(listed_dir, &name)), kind));
            }
        }
        if children.is_empty() {
            break;
        }
        let as_folder = |path: &[u8]| [path, b"/"].concat();
        let asked: Vec<Vec<u8>> = children
            .iter()
            .map(|((path, _), kind)| if *kind == Kind::Dir { as_folder(path) } else { path.clone() })
            .collect();
        let mut answers = git.paths_ignored_bytes(opened, &asked);
        // a link is asked once more as a folder: it is only ever removed as a link, so a rule for folders that names it
        // is enough (a junction that holds `node_modules` must not block the removal for ever)
        let links: Vec<usize> =
            children.iter().enumerate().filter(|(_, (_, kind))| *kind == Kind::Link).map(|(at, _)| at).collect();
        if !links.is_empty() {
            let as_folders: Vec<Vec<u8>> = links.iter().map(|at| as_folder(&children[*at].0.0)).collect();
            for (at, second) in links.iter().zip(git.paths_ignored_bytes(opened, &as_folders)) {
                answers[*at] = either(answers[*at].clone(), second);
            }
        }
        level = Vec::new();
        for (((path, listed), kind), answer) in children.into_iter().zip(answers) {
            match answer {
                IgnoreAnswer::Ignored if kind == Kind::Dir && holding.contains(&folded(&path)) => {
                    level.push((path, listed))
                }
                IgnoreAnswer::Ignored => plan.ignored.push(Ignored { path: path_of(&listed)?, counts: path, kind }),
                IgnoreAnswer::CannotTell(reason) if kind == Kind::Link => {
                    return Err(unsupported_error(
                        REMOVE,
                        format!(
                            "whether the link '{}' is ignored cannot be told ({reason}); nothing was changed",
                            shown(&path)
                        ),
                    ));
                }
                _ if kind == Kind::Dir => level.push((path, listed)),
                _ => plan.untracked.push(shown(&path)),
            }
        }
    }
    Ok(plan)
}

/// The `.git` file last, then the folder, which must be empty by now. A listing that fails, or an entry of it that
/// does, is not "empty": the `.git` file stays, so that the folder still points to its registration.
fn finish_folder(folder: &Path, identity: &Identity) -> Result<()> {
    if !is_same_folder(folder, identity) {
        return Err(replaced_folder());
    }
    let cannot_list = |error: &std::io::Error| {
        partial_error(
            REMOVAL,
            format!(
                "The folder '{}' could not be listed ({}), so it was not deleted. The worktree stays registered; \
                 delete the worktree again.",
                folder.display(),
                clean_os(error)
            ),
        )
    };
    let mut leftover: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(|e| cannot_list(&e))? {
        let name = entry.map_err(|e| cannot_list(&e))?.file_name().to_string_lossy().into_owned();
        if name != ".git" {
            leftover.push(name);
        }
    }
    if !leftover.is_empty() {
        return Err(partial_error(
            REMOVAL,
            format!(
                "These are not ignored and were kept: {}. The worktree stays registered; look at them, then delete the worktree again.",
                list(&leftover)
            ),
        ));
    }
    // The `.git` file is the one raw delete left on the person's side of the folder, because the writer's call refuses
    // Git's own names. It is a plain file that was checked when the removal began (a link or a folder in its place is
    // refused here, never followed), in the worktree's own folder, and it holds only the path of the registration.
    if !is_same_folder(folder, identity) {
        return Err(replaced_folder());
    }
    let git_file = folder.join(".git");
    match see(&git_file) {
        Kind::Missing => {}
        Kind::File => {
            std::fs::remove_file(&git_file)
                .or_else(|first| {
                    let mut permissions = std::fs::metadata(&git_file)?.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    permissions.set_readonly(false);
                    std::fs::set_permissions(&git_file, permissions)?;
                    std::fs::remove_file(&git_file).map_err(|_| first)
                })
                .map_err(|e| {
                    partial_error(REMOVAL, format!("failed to delete '.git': {}; the worktree was kept", clean_os(&e)))
                })?;
        }
        _ => {
            return Err(partial_error(
                REMOVAL,
                "the '.git' of the worktree is not a plain file any more, so it was left as it is; the worktree was kept",
            ));
        }
    }
    // `remove_dir` takes away an empty folder and nothing else (a junction swapped in meanwhile goes as a link, its
    // target is not opened), so this one call needs no check of its own
    if !is_same_folder(folder, identity) {
        return Err(replaced_folder());
    }
    std::fs::remove_dir(folder).map_err(|e| {
        partial_error(
            REMOVAL,
            format!("failed to delete '{}': {}; the worktree was kept", folder.display(), clean_os(&e)),
        )
    })
}

// -------------------------------------------------------------------------------------------------- with --force

/// Everything in the folder, then the folder: the user asked for it. Links are removed as links. The `.git` file is
/// the last file to go, so that a stop leaves a worktree that is still registered and can be removed again.
fn remove_everything(folder: &Path) -> Result<()> {
    let resolved = native_write::resolved_folder(folder);
    let identity = identity_of(&resolved)?;
    let entries = std::fs::read_dir(&resolved)
        .map_err(|e| nothing_changed(format!("failed to delete '{}': {}", folder.display(), clean_os(&e))))?;
    step("worktree-remove:contents", false)?;
    let mut names: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let name = entry
            .map_err(|e| {
                partial_error(
                    REMOVAL,
                    format!(
                        "The folder '{}' could not be listed ({}); the worktree was kept.",
                        folder.display(),
                        clean_os(&e)
                    ),
                )
            })?
            .file_name();
        if name != ".git" {
            names.push(PathBuf::from(name));
        }
    }
    // it is the folder whose contents were listed (a link put under its name since would be listed and emptied)
    if !is_same_folder(&resolved, &identity) {
        return Err(nothing_changed(
            "the folder of the worktree was replaced by another one while it was being looked at",
        ));
    }
    let removal = native_write::remove_untracked_in(&resolved, &names, Some(&identity.0));
    let mut failed = removal.notices;
    if !failed.is_empty() && !removal.removed.is_empty() {
        failed.push(format!("{} of the other paths were already removed before this stopped", removal.removed.len()));
    }
    if !failed.is_empty() {
        return Err(partial_error(
            REMOVAL,
            format!(
                "Not every file could be removed: {}. The worktree was kept; delete the worktree again after closing what \
                 holds them.",
                failed.join("; ")
            ),
        ));
    }
    step("worktree-remove:contents-gone", true)?;
    finish_folder(&resolved, &identity)
}

// ------------------------------------------------------------------------------------------- the registration

/// Deletes the registration, and the folder `worktrees` when it was the last. A reader of ours may still hold a file in
/// the entry for a moment (Windows): another try after a short wait, about two seconds at most.
fn remove_registration(
    git: &Git,
    location: &RepositoryLocation,
    ctx: &Context,
    found: &Registered,
    submodules_go: bool,
) -> Result<()> {
    step("worktree-remove:registration", true)?;
    // (once more: the deletion of the folder can have taken long)
    if !submodules_go && let Some(reason) = native_write::kept_modules::reason(&found.admin) {
        return Err(partial_error(REMOVAL, format!("The worktree's registration was kept: {reason}")));
    }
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
            REMOVAL,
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::index_tests::common::{self, Sandbox};

    /// The `.git` file goes when every thread has ended: one is held at its last file while the others are done, and the file is
    /// still there. (A stop then leaves a worktree that is registered and can be removed again.)
    #[test]
    fn the_git_file_goes_after_the_last_thread() {
        use crate::native_write::{path_removal::before_each_entry, worktree_writer::set_workers};
        use std::sync::atomic::{AtomicBool, Ordering};
        let sandbox = Sandbox::new("remove_git_file_last");
        let folder = sandbox.path(&["tree"]);
        for number in 0..40 {
            sandbox.write(&folder, &format!("d{number}/f.txt"), "one\n");
        }
        sandbox.write(&folder, "held/last.txt", "one\n");
        sandbox.write(&folder, ".git", "gitdir: elsewhere\n");
        let names = |folder: &Path| -> Vec<String> {
            let listed = std::fs::read_dir(folder).unwrap();
            let mut names: Vec<_> = listed.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        let is_seen = std::sync::Arc::new(AtomicBool::new(false));
        let (seen, tree) = (is_seen.clone(), folder.clone());
        before_each_entry(Some(std::sync::Arc::new(move |entry: &str| {
            if entry == "held/last.txt" {
                let begun = std::time::Instant::now();
                while names(&tree) != [".git", "held"] && begun.elapsed().as_secs() < 30 {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                // (time for whoever would not wait)
                std::thread::sleep(std::time::Duration::from_millis(100));
                seen.store(names(&tree) == [".git", "held"], Ordering::SeqCst);
            }
        })));
        set_workers(Some(4));
        let done = remove_everything(&folder);
        set_workers(None);
        before_each_entry(None);
        done.unwrap();
        assert!(is_seen.load(Ordering::SeqCst), "the others were done, and the .git file was there");
        assert!(!folder.exists());
    }

    /// The folder lists its names with the accents in pieces, the index and the rules have them in one.
    #[test]
    fn a_tracked_and_an_ignored_file_count_under_the_name_git_reads() {
        crate::network_stage::in_own_process(
            "native_worktree_remove::tests::a_tracked_and_an_ignored_file_count_under_the_name_git_reads",
            || {
                let sandbox = Sandbox::new("remove_spelling");
                let repo = sandbox.init("repo");
                sandbox.write(&repo, ".gitignore", "cach\u{e9}.d/\nign\u{e9}.txt\n");
                for name in
                    ["file.e\u{301}", "in.e\u{301}/file.e\u{301}", "cache\u{301}.d/x", "in.e\u{301}/igne\u{301}.txt"]
                {
                    sandbox.write(&repo, name, "one\n");
                }
                let tracked =
                    [".gitignore", "file.\u{e9}", "in.\u{e9}/file.\u{e9}"].map(|name| name.as_bytes().to_vec());
                let git = common::native([]);
                let opened = git.open(&repo).unwrap();
                crate::same_names::AS_A_MAC.set(true);
                let plan = plan_leftovers(&git, &opened, &repo, &tracked, false, true).unwrap();
                let again = refuse_changed_leftovers(&git, &opened, &repo, &plan.ignored);
                let as_listed = plan_leftovers(&git, &opened, &repo, &tracked, false, false).unwrap();
                crate::same_names::AS_A_MAC.set(false);
                assert_eq!(plan.untracked, Vec::<String>::new());
                let mut ignored: Vec<_> = plan.ignored.iter().map(|ignored| ignored.path.to_str().unwrap()).collect();
                ignored.sort_unstable();
                assert_eq!(ignored, ["cache\u{301}.d", "in.e\u{301}/igne\u{301}.txt"], "as the folder lists them");
                again.unwrap();
                assert_eq!(as_listed.untracked.len(), 4, "without core.precomposeunicode: {:?}", as_listed.untracked);
                assert!(as_listed.ignored.is_empty());
            },
        );
    }
}
