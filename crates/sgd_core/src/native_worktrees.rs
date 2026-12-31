//! `git worktree add`, `lock`, `unlock` and `move` without a Git program.
//!
//! What Git does, and this does with it (the oracle tests in `tests/native_worktree_*.rs` compare the whole Git folder
//! of two copies of one repository, with times masked):
//! - **add** makes `worktrees/<id>/` in the common folder (`<id>` is the folder's name made a valid reference
//!   component, with a number appended while the name is taken) holding `gitdir` (the working folder's `.git` file, as a
//!   real path with `/`), `commondir` (`../..`), `HEAD`, `ORIG_HEAD`, `index` and `logs/HEAD`, and `<folder>/.git`
//!   (`gitdir: <the admin folder>`). HEAD's reflog gets one line without a message and, for a branch, `reset: moving to
//!   HEAD`. A new branch is made first (`branch: Created from <start>`), with what it follows
//!   (`native_write::new_branch`).
//! - **lock** writes `locked` (the reason and a newline, or nothing); **unlock** removes it; both refuse the main
//!   worktree, and a lock that is, or is not, there.
//! - **move** renames the folder and rewrites `gitdir`; a destination that is an existing folder receives the worktree
//!   inside it.
//! - with `worktree.useRelativePaths` **add** and **move** write both paths relative, and before the first of them the
//!   extension that goes with it (`worktree_place::extension`). Where no way leads from one to the other, as to another
//!   drive, both are whole, and the extension is written all the same.
//!
//! Before anything is created this refuses, by name, what it does not reproduce: a filter other than Git LFS or a
//! `working-tree-encoding` in the tree to check out, a tag of the branch's name. What it takes
//! over from a sparse checkout is in `native_worktree_setup`. The `reference-transaction` hook is asked about the new
//! branch and HEAD before there is a file. A failure at any step, a no of the hook too, removes
//! exactly what this call created (Git leaves the new branch behind when the folder is refused; this does not).
//! `post-checkout` runs in the new folder as Git runs it (no `GIT_DIR`), and a failing one is reported after the
//! worktree is complete, never rolled back.

use crate::Git;
use crate::cancel::Cancel;
use crate::config_value::{self, Choose as _};
use crate::errors::{git_error, unsupported_error};
use crate::lfs::bring;
use crate::lfs::store::Reading;
use crate::model::{RepositoryLocation, Worktree};
use crate::native_worktree_setup::TakenOver;
use crate::native_write::checkout_guards::{self, Change};
use crate::native_write::config_text::{Written, read_text, with_left};
use crate::native_write::guards::{self, BranchVerb, UsesOf, branch_in_use_error, branch_uses};
use crate::native_write::half_made;
use crate::native_write::hooks::{HookFailed, HookSet, RefTransaction, Strength};
use crate::native_write::identity::{self, Ident};
use crate::native_write::index_txn::IndexTxn;
use crate::native_write::new_branch::{self, Follows};
use crate::native_write::sharing;
use crate::native_write::sparse_move::entry_without_stat;
use crate::native_write::worktree_lfs::look_ahead_of_a_new_folder;
use crate::native_write::{worktree_guard, worktree_writer};
use crate::object_id::{Format, zero_beside};
use crate::worktree_place;
use anyhow::Result;
use git2::{AtWork, ErrorCode, Oid, Repository};
use std::path::{Path, PathBuf};

const ADD: &str = "create a worktree";
const DURING: &str = "the worktree was being created";
const LOCK: &str = "lock a worktree";
const MOVE: &str = "move a worktree";

fn io_fatal(error: &std::io::Error) -> anyhow::Error {
    git_error(format!("fatal: {error}"), 128)
}

/// The folder as Git writes it into its own files: resolved, `/` as the separator, no verbatim prefix.
pub(crate) fn real_text(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| resolve_existing_prefix(path));
    let text = resolved.to_string_lossy().into_owned();
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!("//{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    };
    text.replace('\\', "/").trim_end_matches('/').to_string()
}

/// [`real_text`] for what goes into a file (`gitdir`, a worktree's `.git`): a resolved folder that is not UTF-8 is
/// refused. `real_text` spells it with replacement characters, which in a file names another folder, and a `git worktree
/// prune` then drops the registration with its index. Every reader of those files here takes them as UTF-8, so the
/// bytes are not written either. Asked before the first change.
fn written_path(path: &Path, operation: &str) -> Result<String> {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| resolve_existing_prefix(path));
    if resolved.to_str().is_none() {
        return Err(unsupported_error(
            operation,
            format!("the folder {resolved:?} has a name that is not UTF-8 text; nothing was changed"),
        ));
    }
    Ok(real_text(path))
}

/// A path that does not exist (any more) as the system would spell it: its nearest existing parent resolved (long
/// names, links), the rest as written.
fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let full = crate::paths::full_path(path);
    let mut rest = Vec::new();
    let mut at = full.as_path();
    while let Some(parent) = at.parent() {
        if let Some(name) = at.file_name() {
            rest.push(name.to_os_string());
        }
        if let Ok(resolved) = std::fs::canonicalize(parent) {
            return rest.iter().rev().fold(resolved, |built, name| built.join(name));
        }
        at = parent;
    }
    full
}

pub(crate) fn same_place(left: &str, right: &str, ignorecase: bool) -> bool {
    if ignorecase { left.to_lowercase() == right.to_lowercase() } else { left == right }
}

// ---------------------------------------------------------------------------------------------------------------
// the repository's side

pub(crate) struct Context {
    pub(crate) repo: Repository,
    pub(crate) common: PathBuf,
    pub(crate) ignorecase: bool,
}

pub(crate) fn context(git: &Git, location: &RepositoryLocation, operation: &str) -> Result<Context> {
    if let Err(reason) = git.config_context().activate() {
        return Err(unsupported_error(operation, reason.reason().to_string()));
    }
    let repo = Repository::open(location.command_directory())
        .map_err(|e| git_error(format!("fatal: {}", e.message()), 128))?;
    let config =
        repo.config().map_err(|e| unsupported_error(operation, format!("the configuration cannot be read ({e})")))?;
    if let Some(decline) = crate::native::unreadable_include(&config) {
        return Err(unsupported_error(operation, decline.reason().to_string()));
    }
    sharing::read(&repo, &config, operation)?;
    let ignorecase = config.get_bool("core.ignorecase").unwrap_or(false);
    Ok(Context { common: repo.commondir().to_path_buf(), repo, ignorecase })
}

/// One registered worktree: its admin folder, the folder it says it is at, and whether it is the main one.
pub(crate) struct Registered {
    pub(crate) admin: PathBuf,
    pub(crate) path: String,
    pub(crate) main: bool,
}

pub(crate) fn registered(ctx: &Context) -> Vec<Registered> {
    let main_path = ctx.common.parent().map(real_text).unwrap_or_default();
    let mut found = vec![Registered { admin: ctx.common.clone(), path: main_path, main: true }];
    if let Ok(entries) = std::fs::read_dir(ctx.common.join("worktrees")) {
        let mut folders: Vec<_> = entries.flatten().filter(|e| e.path().is_dir()).collect();
        folders.sort_by_key(|e| e.file_name());
        for entry in folders {
            let Some(place) = crate::worktree_place::of(&entry.path()) else { continue };
            let Some(path) = place.folder.to_str().map(str::to_string) else { continue };
            found.push(Registered { admin: entry.path(), path, main: false });
        }
    }
    found
}

/// The worktree in the folder `arg`: the one that is written exactly so, else the only one that differs in capitals. With
/// `core.ignorecase` on a disk that tells `wt` and `WT` apart, Git takes one of the two for either name.
pub(crate) fn find<'a>(ctx: &Context, all: &'a [Registered], arg: &str) -> Result<Option<&'a Registered>> {
    let wanted = real_text(Path::new(arg));
    let places: Vec<(String, &Registered)> = all.iter().map(|r| (real_text(Path::new(&r.path)), r)).collect();
    if let Some((_, exact)) = places.iter().find(|(place, _)| *place == wanted) {
        return Ok(Some(exact));
    }
    let alike: Vec<_> = places.iter().filter(|(place, _)| is_the_place(place, &wanted, ctx.ignorecase)).collect();
    if alike.len() > 1 {
        let names: Vec<String> = alike.iter().map(|(place, _)| format!("'{place}'")).collect();
        return Err(git_error(
            format!(
                "fatal: '{arg}' is no worktree as it is written, and more than one differs from it only in capitals: {}; \
                 nothing was changed",
                names.join(", ")
            ),
            128,
        ));
    }
    Ok(alike.first().map(|(_, only)| *only))
}

/// [`same_place`] where the disk does not have two folders for the two spellings.
pub(crate) fn is_the_place(place: &str, wanted: &str, ignorecase: bool) -> bool {
    same_place(place, wanted, ignorecase)
        && (place == wanted || !crate::same_names::is_another_file(Path::new(place), Path::new(wanted)))
}

/// Why the worktree is locked: `None` when it is not (the `locked` file is not there). A file that is there and cannot
/// be read is not "not locked": Git dies there (`failed to read '…/locked'`), and so does this.
pub(crate) fn lock_reason(admin: &Path) -> Result<Option<String>> {
    let file = admin.join("locked");
    match std::fs::read(&file) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']).to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            let id = admin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let in_git = admin.parent().and_then(Path::parent).and_then(Path::file_name).is_some_and(|n| n == ".git");
            let shown = if in_git { format!(".git/worktrees/{id}/locked") } else { real_text(&file) };
            Err(git_error(format!("fatal: failed to read '{shown}': {}", clean_os(&error)), 128))
        }
    }
}

/// What Git looks at after "already exists": whether `path` is the folder of a registered worktree (whose folder is
/// missing), locked or not, and `command` is what Git's message tells to override with.
fn refuse_registered(ctx: &Context, all: &[Registered], path_text: &str, command: &str) -> Result<()> {
    // (any spelling is in the way here, as with Git)
    let wanted = real_text(Path::new(path_text));
    let is_it = |ignorecase| all.iter().find(|r| same_place(&real_text(Path::new(&r.path)), &wanted, ignorecase));
    let Some(known) = is_it(false).or_else(|| is_it(ctx.ignorecase)) else { return Ok(()) };
    if known.main {
        return Err(git_error(format!("fatal: '{path_text}' already exists"), 128));
    }
    // (Git's advice deletes what a submodule has only there)
    let warning = crate::native_write::kept_modules::warning(&known.admin);
    let warning = warning.map(|warning| format!("\n{warning}")).unwrap_or_default();
    Err(match lock_reason(&known.admin)? {
        Some(_) => git_error(
            format!(
                "fatal: '{path_text}' is a missing but locked worktree;\nuse '{command} -f -f' to override, or 'unlock' and 'prune' or 'remove' to clear{warning}"
            ),
            128,
        ),
        None => git_error(
            format!(
                "fatal: '{path_text}' is a missing but already registered worktree;\nuse '{command} -f' to override, or 'prune' or 'remove' to clear{warning}"
            ),
            128,
        ),
    })
}

fn lock_error_text(prefix: &str, arg: &str, reason: &str) -> anyhow::Error {
    if reason.is_empty() {
        git_error(format!("fatal: '{arg}' {prefix}"), 128)
    } else {
        git_error(format!("fatal: '{arg}' {prefix}, reason: {reason}"), 128)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// lock, unlock

pub(crate) fn lock(git: &Git, location: &RepositoryLocation, worktree: &Worktree, reason: Option<&str>) -> Result<()> {
    let ctx = context(git, location, LOCK)?;
    let arg = worktree.path.to_string_lossy().into_owned();
    let all = registered(&ctx);
    let Some(found) = find(&ctx, &all, &arg)? else {
        return Err(git_error(format!("fatal: '{arg}' is not a working tree"), 128));
    };
    if found.main {
        return Err(git_error("fatal: The main working tree cannot be locked or unlocked", 128));
    }
    if let Some(existing) = lock_reason(&found.admin)? {
        return Err(lock_error_text("is already locked", &arg, &existing));
    }
    let content = reason.map(|r| format!("{r}\n")).unwrap_or_default();
    crate::written::write(found.admin.join("locked"), content).map_err(|e| io_fatal(&e))
}

pub(crate) fn unlock(git: &Git, location: &RepositoryLocation, worktree: &Worktree) -> Result<()> {
    let ctx = context(git, location, LOCK)?;
    let arg = worktree.path.to_string_lossy().into_owned();
    let all = registered(&ctx);
    let Some(found) = find(&ctx, &all, &arg)? else {
        return Err(git_error(format!("fatal: '{arg}' is not a working tree"), 128));
    };
    if found.main {
        return Err(git_error("fatal: The main working tree cannot be locked or unlocked", 128));
    }
    if lock_reason(&found.admin)?.is_none() {
        return Err(git_error(format!("fatal: '{arg}' is not locked"), 128));
    }
    std::fs::remove_file(found.admin.join("locked")).map_err(|e| io_fatal(&e))
}

// ---------------------------------------------------------------------------------------------------------------
// move

pub(crate) fn relocate(
    git: &Git,
    location: &RepositoryLocation,
    worktree: &Worktree,
    destination: &Path,
) -> Result<()> {
    let ctx = context(git, location, MOVE)?;
    let arg = worktree.path.to_string_lossy().into_owned();
    let all = registered(&ctx);
    let Some(found) = find(&ctx, &all, &arg)? else {
        return Err(git_error(format!("fatal: '{arg}' is not a working tree"), 128));
    };
    if found.main {
        return Err(git_error(format!("fatal: '{arg}' is a main working tree"), 128));
    }
    written_path(destination, MOVE)?;
    let is_gone = is_gone_from_its_place(found);
    if let Some(now) = moved_folder(found, destination) {
        refuse_locked(&found.admin)?;
        refuse_submodules(&found.admin, &now, git.format_for(location)?, MOVE)?;
        let now = written_path(&now, MOVE)?;
        let is_there = |other: &&Registered| is_the_place(&real_text(Path::new(&other.path)), &now, ctx.ignorecase);
        if let Some(other) = all.iter().filter(|other| other.admin != found.admin).find(is_there) {
            let id = other.admin.file_name().unwrap_or_default().to_string_lossy();
            let why = format!("'{now}' is registered as the folder of another worktree, '{id}'; nothing was changed");
            return Err(unsupported_error(MOVE, why));
        }
        let links = Links::of(&ctx, &found.admin, &now, MOVE)?;
        // (first the file that proves whose folder it is, which is right in both states)
        point_whole(Path::new(&now), &found.admin)?;
        let mut left = Vec::new();
        links.register(&ctx, &found.admin, &mut left).map_err(|error| with_left(error, &left))?;
        return links.point(Path::new(&now));
    }
    let mut target = destination.to_string_lossy().into_owned();
    if destination.is_dir() {
        let name = arg.trim_end_matches(['/', '\\']);
        let Some(at) = name.rfind(['/', '\\']) else {
            return Err(git_error(format!("fatal: could not figure out destination name from '{arg}'"), 128));
        };
        target = format!("{}{}", target.trim_end_matches(['/', '\\']), &name[at..]);
    }
    // as with Git, an existing folder is in the way unless it is empty
    let target_path = Path::new(&target);
    if target_path.exists() {
        let empty_folder = target_path.is_dir() && std::fs::read_dir(target_path).is_ok_and(|mut e| e.next().is_none());
        if !empty_folder {
            return Err(git_error(format!("fatal: '{target}' already exists"), 128));
        }
        refuse_registered(&ctx, &all, &target, "move")?;
        return Err(unsupported_error(MOVE, "the destination is an empty folder, which Git moves the worktree onto"));
    }
    refuse_registered(&ctx, &all, &target, "move")?;
    let source = PathBuf::from(&found.path);
    if !source.join(".git").is_file() || !source.is_dir() {
        let mut said = format!(
            "fatal: validation failed, cannot move working tree: '{}' does not exist",
            source.join(".git").display()
        )
        .replace('\\', "/");
        if is_gone {
            said.push_str("\nThe folder is not at its place. If it was moved, choose the folder where it is now.");
        }
        return Err(git_error(said, 128));
    }
    refuse_locked(&found.admin)?;
    refuse_submodules(&found.admin, &source, git.format_for(location)?, MOVE)?;
    if let Some(parent) = Path::new(&target).parent().filter(|p| !p.as_os_str().is_empty()) {
        // Git does not create the destination's parents
        if !parent.is_dir() {
            return Err(git_error(
                format!("fatal: failed to move '{arg}' to '{target}': No such file or directory"),
                128,
            ));
        }
    }
    let moved_to = written_path(Path::new(&target), MOVE)?;
    let links = Links::of(&ctx, &found.admin, &moved_to, MOVE)?;
    let relative = point_whole(&source, &found.admin)?;
    let as_before = |folder: &Path| {
        if let Some(text) = &relative {
            // (when that fails the whole path stays, which leads there as well)
            let _ = write_in_place(&folder.join(".git"), text);
        }
    };
    std::fs::rename(&source, &target).map_err(|e| {
        as_before(&source);
        git_error(format!("fatal: failed to move '{arg}' to '{target}': {}", clean_os(&e)), 128)
    })?;
    let mut left = Vec::new();
    if let Err(error) = links.register(&ctx, &found.admin, &mut left) {
        // (the file is as it was)
        let back = crate::native_write::failpoint("worktree-move:back");
        let Err(stays) = back.and_then(|()| std::fs::rename(&target, &source)) else {
            as_before(&source);
            return Err(with_left(error, &left));
        };
        let why = format!(
            "The folder is now at '{target}': its new place could not be registered ({}), and it could not be moved back ({}). \
             Its files are whole. Moving the worktree to '{target}' again finishes it.",
            clean(error.to_string().trim_start_matches("fatal: ")),
            clean_os(&stays)
        );
        return Err(with_left(crate::native_write::partial_error(MOVE, why), &left));
    }
    links.point(Path::new(&target))
}

fn refuse_locked(admin: &Path) -> Result<()> {
    let Some(reason) = lock_reason(admin)? else { return Ok(()) };
    let why = if reason.is_empty() { ";".to_string() } else { format!(", lock reason: {reason}") };
    let said = format!("fatal: cannot move a locked working tree{why}\nuse 'move -f -f' to override or unlock first");
    Err(git_error(said, 128))
}

/// What the registration of a worktree and the `.git` file of its folder hold to name each other.
struct Links {
    /// `worktree.useRelativePaths` is on: the extension goes with it, whatever the paths are.
    is_on: bool,
    /// It is on, and a way leads from one to the other. (There is none to another drive: whole paths then.)
    are_relative: bool,
    gitdir: String,
    dot_git: String,
}

impl Links {
    /// For the registration `admin` (when it is not there yet, one like it) and the folder ([`written_path`]). What
    /// stops the extension is refused here, before anything is changed.
    fn of(ctx: &Context, admin: &Path, folder: &str, operation: &str) -> Result<Links> {
        let config = ctx.repo.config()?;
        let is_on = config_value::flag(&config, "worktree.useRelativePaths").unsupported(operation)? == Some(true);
        let links = Links::between(&written_path(admin, operation)?, folder, is_on);
        if links.is_on {
            drop(worktree_place::extension(&ctx.common, operation)?);
        }
        Ok(links)
    }

    fn between(admin: &str, folder: &str, is_on: bool) -> Links {
        let dot_git = format!("{folder}/.git");
        let ways = worktree_place::way(admin, &dot_git).zip(worktree_place::way(folder, admin)).filter(|_| is_on);
        let are_relative = ways.is_some();
        let (gitdir, dot_git) = ways.unwrap_or((dot_git, admin.to_string()));
        Links { is_on, are_relative, gitdir: format!("{gitdir}\n"), dot_git: format!("gitdir: {dot_git}\n") }
    }

    /// Turns the extension on where the setting is, before the first of the paths is written. `left` gets a word on it:
    /// it stays on when a later step fails, as with Git.
    fn turn_extension_on(&self, ctx: &Context, operation: &str, left: &mut Vec<String>) -> Result<()> {
        if self.is_on
            && let Some((held, text)) = worktree_place::extension(&ctx.common, operation)?
        {
            held.commit(&text)?;
            left.push(
                "the setting extensions.relativeWorktrees, with which a Git before 2.48 does not open the repository"
                    .into(),
            );
        }
        Ok(())
    }

    /// Writes where the worktree of the registration `admin` is.
    fn register(&self, ctx: &Context, admin: &Path, left: &mut Vec<String>) -> Result<()> {
        self.turn_extension_on(ctx, MOVE, left)?;
        write_in_place(&admin.join("gitdir"), self.gitdir.as_bytes()).map_err(|error| io_fatal(&error))
    }

    /// The last step of a move: the `.git` file, which [`point_whole`] has left with a whole path. A relative one is
    /// right only when the folder is at its new place.
    fn point(&self, folder: &Path) -> Result<()> {
        if !self.are_relative {
            return Ok(());
        }
        write_in_place(&folder.join(".git"), self.dot_git.as_bytes()).map_err(|error| {
            let why = format!(
                "The worktree is now at '{}' and works there. Only its .git file still names the repository by a whole path: \
                 it could not be written ({}).",
                folder.display(),
                clean_os(&error)
            );
            crate::native_write::partial_error(MOVE, why)
        })
    }
}

/// Writes a file of a worktree that is there. (Git writes into it, so it keeps its mode.)
fn write_in_place(file: &Path, text: &[u8]) -> std::io::Result<()> {
    let before = std::fs::metadata(file).map(|file| file.permissions());
    sharing::as_umask(|| crate::native_write::lock_file::write_whole(file, text, None))?;
    if let Ok(before) = before
        && std::fs::metadata(file).is_ok_and(|now| now.permissions() != before)
    {
        let _ = std::fs::set_permissions(file, before);
    }
    Ok(())
}

/// Git writes the `.git` file of a moved worktree with a whole path. Where it is relative, that is done before the folder is
/// moved: such a path leads elsewhere from the new place, and the whole one is right in both. What the file held is returned.
fn point_whole(folder: &Path, admin: &Path) -> Result<Option<Vec<u8>>> {
    let file = folder.join(".git");
    let held = crate::plain_file::read(&file).map_err(|error| io_fatal(&error))?;
    let named = held.strip_prefix(b"gitdir: ").and_then(|path| crate::paths::from_bytes(path.trim_ascii_end()));
    if named.is_none_or(|path| path.is_absolute()) {
        return Ok(None);
    }
    let text = format!("gitdir: {}\n", written_path(admin, MOVE)?);
    write_in_place(&file, text.as_bytes()).map_err(|error| io_fatal(&error))?;
    Ok(Some(held))
}

fn is_gone_from_its_place(found: &Registered) -> bool {
    std::fs::symlink_metadata(&found.path).is_err_and(|error| crate::not_there::is_missing(&error))
}

/// Where the folder of the worktree is now, when it is gone from its place: `chosen`, or the folder of its name in it. The
/// proof is its `.git` file. A move leaves this that was stopped before it wrote the registration, and so does a person
/// who moved the folder. (`git worktree repair` also takes a copy of a folder that is still at its place, and a locked one.)
fn moved_folder(found: &Registered, chosen: &Path) -> Option<PathBuf> {
    let inside = Path::new(&found.path).file_name().map(|name| chosen.join(name));
    let mut places = std::iter::once(chosen.to_path_buf()).chain(inside);
    if !is_gone_from_its_place(found) { None } else { places.find(|folder| names(folder, found)) }
}

/// Whether the `.git` file of `folder` names the registration `found`. A relative path that leads nowhere from there is read
/// from the folder's old place: it was right there. (One that leads to another registration belongs to another repository.)
fn names(folder: &Path, found: &Registered) -> bool {
    let file = folder.join(".git");
    if !std::fs::symlink_metadata(&file).is_ok_and(|file| file.is_file()) {
        return false;
    }
    let text = crate::plain_file::read(&file).unwrap_or_default();
    let named = text.strip_prefix(b"gitdir: ").and_then(|path| crate::paths::from_bytes(path.trim_ascii_end()));
    let Some(named) = named else { return false };
    let there = std::fs::canonicalize(folder.join(&named)).ok();
    let there = there.unwrap_or_else(|| crate::worktree_place::followed(Path::new(&found.path), &named));
    std::fs::canonicalize(&found.admin).is_ok_and(|admin| admin == there)
}

/// [`Git::moved_worktree_folder`]
pub(crate) fn moved_worktree_folder(
    git: &Git,
    location: &RepositoryLocation,
    worktree: &Worktree,
    chosen: &Path,
) -> Result<Option<PathBuf>> {
    let ctx = context(git, location, MOVE)?;
    let all = registered(&ctx);
    let found = find(&ctx, &all, &worktree.path.to_string_lossy())?.filter(|found| !found.main);
    Ok(found.and_then(|found| moved_folder(found, chosen)))
}

pub(crate) fn clean_os(error: &std::io::Error) -> String {
    clean(&error.to_string()).to_string()
}

/// "No such file or directory (os error 2)" -> Git's strerror text
fn clean(text: &str) -> &str {
    text.split(" (os error").next().unwrap_or(text)
}

/// A worktree with a checked-out submodule is neither moved nor removed.
///
/// Git looks at `<admin>/modules` first (the Git directories of the submodules, kept after a deinitialisation too), then
/// at the index. An index that is there but that this engine cannot read does not say "no submodules": the move is
/// refused, with nothing changed. No index at all has none.
pub(crate) fn refuse_submodules(admin: &Path, folder: &Path, ids: Format, operation: &str) -> Result<()> {
    const MESSAGE: &str = "fatal: working trees containing submodules cannot be moved or removed";
    if admin.join("modules").is_dir() {
        return Err(git_error(MESSAGE, 128));
    }
    let file = admin.join("index");
    let index = match ids.open_index(&file) {
        Ok(index) => index,
        Err(_) if !file.exists() => return Ok(()),
        Err(error) => {
            return Err(unsupported_error(
                operation,
                format!(
                    "the index of the worktree cannot be read here ({}), so submodules cannot be ruled out; nothing was changed",
                    error.message()
                ),
            ));
        }
    };
    for entry in index.iter() {
        if entry.mode & 0o170000 == 0o160000 {
            // (the name's own bytes: with replacement characters it is another folder, and the submodule is missed)
            #[cfg(unix)]
            let relative = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&entry.path);
            #[cfg(not(unix))]
            let relative = &*String::from_utf8_lossy(&entry.path);
            if folder.join(relative).join(".git").exists() {
                return Err(git_error(MESSAGE, 128));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// add

/// Where the new branch starts and whether it follows a remote branch.
struct Start {
    id: Oid,
    /// The start point as typed, for the reflog.
    typed: String,
    /// The reference the start is; None for a commit that is written in another way.
    reference: Option<String>,
}

/// The name of the folder in `worktrees/`, made a valid part of a reference name as Git makes it.
pub(crate) fn sanitized_name(raw: &str) -> String {
    let mut out = String::new();
    let mut last = '\0';
    for ch in raw.chars() {
        let forbidden = ch.is_control() || matches!(ch, ' ' | '~' | '^' | ':' | '?' | '[' | '\\' | '*' | '\u{7f}');
        if ch == '.' && last == '.' {
            // ".." collapses to one "."
        } else if forbidden || (ch == '{' && last == '@') {
            out.push('-');
        } else {
            out.push(ch);
        }
        last = ch;
    }
    if out.starts_with('.') {
        out.replace_range(..1, "-");
    }
    while out.ends_with(".lock") {
        out.truncate(out.len() - ".lock".len());
    }
    if out.ends_with('.') {
        out.pop();
        out.push('-');
    }
    if out == "@" {
        out = "-".to_string();
    }
    out
}

fn base_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).to_string()
}

/// Git writes and removes the files of a linked worktree wherever its folder is, and asks for an entry in `safe.directory` only
/// when it is opened by itself. The one registered in `admin` is opened without while the value lives. (None: with the whole
/// question.)
pub(crate) fn at_work_in(ctx: &Context, admin: &Path) -> Option<AtWork> {
    AtWork::worktree(&ctx.repo, admin.file_name()?.to_str()?).ok()
}

/// What this call made, so that a failure takes exactly that away.
#[derive(Default)]
struct Journal {
    /// The parent folders this call made (empty when made): they go only while they are still empty, because somebody
    /// else may have put files in them since.
    folders: Vec<PathBuf>,
    /// The worktree's own folder, when this call made it: it goes with whatever is in it, as with Git.
    made: Option<PathBuf>,
    /// An existing empty folder the worktree is made in: its contents go on undo, the folder stays.
    emptied: Option<PathBuf>,
    admin: Option<PathBuf>,
    /// Until the call ends the worktree is opened as one that this repository makes ([`at_work_in`]).
    at_work: Option<AtWork>,
    branch: Option<(String, Oid)>,
    /// The branch whose settings were set, and that edit.
    settings: Option<(String, Written)>,
    /// What stays when the making fails, in words ([`Links::turn_extension_on`]).
    left: Vec<String>,
}

impl Journal {
    /// Takes back what this call made. Returns what it could not take back because somebody else changed it since
    /// (named for the error that is shown).
    fn undo(&mut self, ctx: &Context) -> Vec<String> {
        let mut notes = std::mem::take(&mut self.left);
        if let Some(root) = self.emptied.take()
            && let Ok(entries) = std::fs::read_dir(&root)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                let _ = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
            }
        }
        if let Some(folder) = self.made.take() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        for folder in self.folders.drain(..).rev() {
            let _ = std::fs::remove_dir(&folder);
        }
        // (a hook, or another program, can have put a submodule into it by now)
        let kept = self.admin.as_ref().and_then(|admin| crate::native_write::kept_modules::reason(admin));
        if let (Some(admin), Some(kept)) = (&self.admin, &kept) {
            notes.push(format!("The registration {} was left: {kept}.", admin.display()));
        }
        if let Some(admin) = self.admin.take().filter(|_| kept.is_none()) {
            let _ = std::fs::remove_dir_all(&admin);
            let parent = admin.parent().map(Path::to_path_buf);
            if let Some(parent) = parent
                && std::fs::read_dir(&parent).is_ok_and(|mut e| e.next().is_none())
            {
                let _ = std::fs::remove_dir(&parent);
            }
        }
        if let Some((name, written)) = self.settings.take() {
            notes.extend(written.take_back_settings(ADD, ("branch", &name), &Written::UPSTREAM));
        }
        if let Some((full, id)) = self.branch.take() {
            crate::ref_store::take_back_ref(&ctx.repo, &full, id, ADD);
        }
        notes
    }
}

fn refuse_unreproduced(ctx: &Context, mut hooks: HookSet) -> Result<HookSet> {
    let config = ctx.repo.config()?;
    guards::refuse_valueless(
        &config,
        ADD,
        &["core.sparsecheckout", "extensions.worktreeconfig", "branch.autosetuprebase"],
    )?;
    hooks.ensure_runnable(ADD, &["post-checkout", "reference-transaction", "post-index-change"])?;
    Ok(hooks)
}

/// Takes back what was made. A hook that has heard of the new branch hears that it is gone: it is told, not asked.
fn take_back(journal: &mut Journal, ctx: &Context, hooks: &mut HookSet) -> Vec<String> {
    let made = journal.branch.clone();
    let left = journal.undo(ctx);
    if let Some((full, id)) = made
        && ctx.repo.find_reference(&full).is_err()
    {
        RefTransaction::deletion(id, &full).committed(hooks);
    }
    left
}

/// `post-index-change` is the hook of the new worktree, by its own settings (an `includeIf`). What stops Git there takes
/// the worktree back.
fn index_was_written(git: &Git, work: &Path) -> Result<()> {
    let repo = Repository::open(work).map_err(|e| crate::native_write::fatal(&e))?;
    let mut hooks = HookSet::locate(git, &repo, ADD)?;
    hooks.ensure_runnable(ADD, &["post-index-change"])?;
    crate::native_write::hooks::index_changed(&mut hooks, true);
    Ok(())
}

/// The start point's commit; Git's "invalid reference" when it names none.
fn resolve_start(repo: &Repository, typed: &str) -> Result<Start> {
    let invalid = || git_error(format!("fatal: invalid reference: {typed}"), 128);
    let (object, reference) = repo.revparse_ext(typed).map_err(|_| invalid())?;
    let commit = object.peel_to_commit().map_err(|_| invalid())?;
    // (`two/side~0` is a commit; `HEAD` and `two` stand for the branch they lead to)
    let reference = reference.filter(|_| !typed.contains(['~', '^', ':'])).and_then(|found| found.resolve().ok());
    let reference = reference.and_then(|found| found.name().ok().map(str::to_string));
    Ok(Start { id: commit.id(), typed: typed.to_string(), reference })
}

fn reflog_line(old: Oid, new: Oid, who: &Ident, message: Option<&str>) -> String {
    let line = crate::native_write::head::now_line(old, new, who, "");
    let line = line.trim_end_matches('\n').trim_end_matches('\t');
    match message {
        Some(message) => format!("{line}\t{message}\n"),
        None => format!("{line}\n"),
    }
}

/// Windows takes a trailing dot or space off a name (`std::path::absolute` does too), so that a folder it is asked to
/// make is not the one asked for. Git fails there ("Invalid argument", after it made the branch); this refuses before
/// anything is made, and must see the path as it was typed.
pub(crate) fn refuse_unmakeable_name(typed: &Path) -> Result<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    let text = typed.to_string_lossy().into_owned();
    let names: Vec<String> = typed
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let bad = |name: &str| name.ends_with('.') || name.ends_with(' ');
    if let Some(last) = names.last().filter(|name| name.ends_with('.')) {
        return Err(git_error(
            format!("fatal: could not create directory of '.git/worktrees/{last}': Invalid argument"),
            128,
        ));
    }
    if names.iter().any(|name| bad(name)) {
        return Err(git_error(
            format!(
                "fatal: could not create leading directories of '{}/.git': Invalid argument",
                text.trim_end_matches(['/', '\\'])
            ),
            128,
        ));
    }
    Ok(())
}

/// `git worktree add` (a new branch from `start`, or the existing local branch `branch`) in `path`.
pub(crate) fn add(
    git: &Git,
    location: &RepositoryLocation,
    path: &Path,
    branch: &str,
    start: Option<&str>,
    cancel: &Cancel,
    round: bring::Round<'_>,
) -> Result<()> {
    cancel.check()?;
    let ctx = context(git, location, ADD)?;
    let has_relative_on = Links::of(&ctx, &ctx.common, &written_path(path, ADD)?, ADD)?.is_on;
    let mut hooks = refuse_unreproduced(&ctx, HookSet::locate(git, &ctx.repo, ADD)?)?;
    let taken_over = TakenOver::read(&ctx.repo, ADD)?;
    let path_text = path.to_string_lossy().into_owned();
    let full_branch = format!("refs/heads/{branch}");

    // what the worktree will hold, and the start, in Git's order of refusals
    let (target, new_start) = match start {
        Some(start_text) => {
            let resolved = resolve_start(&ctx.repo, start_text)?;
            (resolved.id, Some(resolved))
        }
        None => {
            let reference = ctx.repo.find_reference(&full_branch).ok().and_then(|r| r.target());
            let Some(id) = reference else {
                return Err(git_error(format!("fatal: invalid reference: {branch}"), 128));
            };
            for other in ["refs/tags/", "refs/remotes/"] {
                let name = format!("{other}{branch}");
                if ctx.repo.find_reference(&name).is_ok() {
                    return Err(unsupported_error(
                        ADD,
                        format!(
                            "{name} exists as well as the branch, and Git would pick by its own rules; nothing was changed"
                        ),
                    ));
                }
            }
            (id, None)
        }
    };
    if new_start.is_some() {
        if branch.starts_with('-') || !git2::Branch::name_is_valid(branch).unwrap_or(false) {
            // Git 2.56.1: `git help check-ref-format`, and `git config set advice.…` unless the advice is set
            let advice = ctx.repo.config().and_then(|config| config.get_bool("advice.refsyntax")).ok();
            let mut message = format!("fatal: '{branch}' is not a valid branch name");
            if advice != Some(false) {
                message.push_str("\nhint: See 'git help check-ref-format'");
                if advice.is_none() {
                    message.push_str("\nhint: Disable this message with \"git config set advice.refSyntax false\"");
                }
            }
            return Err(git_error(message, 255));
        }
        let is_there = ctx.repo.find_reference(&full_branch).is_ok()
            || !crate::ref_store::stored_alike(&ctx.common, &full_branch)?.is_empty();
        if is_there {
            return Err(git_error(format!("fatal: a branch named '{branch}' already exists"), 255));
        }
        if let Some(stored) = crate::ref_store::refs::packed_in_place_of(&ctx.repo, &full_branch)?.first() {
            let stored = stored.strip_prefix("refs/heads/").unwrap_or(stored);
            return Err(crate::ref_store::refs::has_the_place(stored, branch, 255));
        }
    }

    // the folder
    if base_name(&path_text) == "@" {
        // Git makes the worktree and then fails with "could not find created worktree '@'", leaving it half done
        return Err(unsupported_error(ADD, "Git cannot add a worktree whose folder is called @"));
    }
    let mut ancestor = path.parent();
    while let Some(folder) = ancestor.filter(|folder| !folder.as_os_str().is_empty()) {
        match std::fs::metadata(folder) {
            Ok(found) if !found.is_dir() => {
                return Err(git_error(
                    format!("fatal: could not create leading directories of '{path_text}/.git': Not a directory"),
                    128,
                ));
            }
            Ok(_) => break,
            Err(_) => ancestor = folder.parent(),
        }
    }
    let existing = path.exists();
    if existing && !(path.is_dir() && std::fs::read_dir(path).map(|mut e| e.next().is_none()).unwrap_or(false)) {
        return Err(git_error(format!("fatal: '{path_text}' already exists"), 128));
    }
    let all = registered(&ctx);
    refuse_registered(&ctx, &all, &path_text, "add")?;
    if new_start.is_none() {
        let uses = branch_uses(&ctx.repo, branch, true, UsesOf::Head)?;
        if !uses.is_empty() {
            return Err(branch_in_use_error(&uses, branch, BranchVerb::Switch));
        }
    }

    // the tree: what would be converted is refused before anything is made
    let commit = ctx.repo.find_commit(target).map_err(|e| crate::native_write::fatal(&e))?;
    let tree = commit.tree().map_err(|e| crate::native_write::fatal(&e))?;
    let (changes, left_out) = taken_over.split(checkout_guards::changes(&ctx.repo, None, &tree)?);
    refuse_conversions(&ctx.repo, git, &changes, &left_out)?;
    let follows = match &new_start {
        Some(start) => {
            let ids = Format::of(&ctx.repo).map_err(|e| crate::native_write::fatal(&e))?;
            new_branch::follows(&config_value::as_they_are(&ctx.repo)?, ids, branch, start.reference.as_deref(), ADD)?
        }
        None => None,
    };
    let who = identity::reflog_committer(git, &config_value::as_they_are(&ctx.repo)?, None)?;
    // Large files are downloaded before the branch and the folder are made. (The settings of a new branch are not written yet;
    // git-lfs asks the remote that they will name.)
    let reading = Reading::new(cancel);
    let from = bring::From {
        commit: target,
        reference: new_start.is_none().then_some(full_branch.as_str()),
        remote: bring::Remote::named(
            follows.as_ref().map(|follows| follows.remote.as_str()).filter(|remote| *remote != "."),
        ),
        stays: bring::NOTHING,
    };
    let place = path.ancestors().find(|folder| folder.is_dir()).unwrap_or(&ctx.common);
    bring::listed(&reading, &from, round, || {
        look_ahead_of_a_new_folder(git, &ctx.repo, place, &tree, ADD, &changes, &reading)
    })?;
    cancel.check()?;

    // nothing has been touched so far
    let mut journal = Journal::default();
    // A panic in the build (a bug, or a library that fails) undoes what was made too, then goes on unwinding to
    // whoever reports it: a half-made worktree is not left behind with its "initializing" mark.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        build(
            git,
            &ctx,
            &mut journal,
            &mut hooks,
            &BuildRequest {
                path,
                path_text: &path_text,
                has_relative_on,
                existing,
                branch,
                full_branch: &full_branch,
                target,
                changes: &changes,
                left_out: &left_out,
                taken_over: &taken_over,
                new_start: new_start.as_ref(),
                follows: follows.as_ref(),
                who: &who,
                reading: &reading,
                from: &from,
                round,
                cancel,
            },
        )
    }));
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(panic) => {
            journal.undo(&ctx);
            std::panic::resume_unwind(panic);
        }
    };
    let (admin, work) = match outcome {
        Ok(done) => done,
        Err(error) => {
            return Err(with_left(error, &take_back(&mut journal, &ctx, &mut hooks)));
        }
    };
    let _ = admin;
    if let Err(error) = index_was_written(git, &work) {
        return Err(with_left(error, &take_back(&mut journal, &ctx, &mut hooks)));
    }
    // post-checkout is the one of the checkout this came from, and runs in the new folder, as with Git
    hooks.run_in(&work);
    hooks.omit_git_dir();
    let run = hooks.run(
        "post-checkout",
        &[zero_beside(target).to_string(), target.to_string(), "1".into()],
        None,
        &[],
        Strength::Reports,
        &Cancel::new(),
    );
    match run {
        Ok(Some(run)) if run.code != 0 => Err(anyhow::Error::new(HookFailed::from(run))),
        Ok(_) => Ok(()),
        Err(error) => Err(error),
    }
}

fn refuse_conversions(repo: &Repository, git: &Git, changes: &[Change], left_out: &[Change]) -> Result<()> {
    // (an attribute file that is left out still speaks for the files below its folder)
    let speaks = |file: &&Change| {
        let folder =
            file.path.strip_suffix(".gitattributes").filter(|folder| folder.is_empty() || folder.ends_with('/'));
        folder.is_some_and(|folder| changes.iter().any(|change| change.path.starts_with(folder)))
    };
    let rules: Vec<Change> = left_out.iter().filter(speaks).cloned().collect();
    guards::refuse_attribute_files_naming_filters(repo, ADD, &rules)?;
    guards::refuse_attribute_files_naming_filters(repo, ADD, changes)?;
    let index = crate::native_write::format_of(repo)?.new_index().map_err(|e| crate::native_write::fatal(&e))?;
    guards::refuse_filtered_switch(git, repo, &index, ADD, changes)
}

struct BuildRequest<'a> {
    path: &'a Path,
    path_text: &'a str,
    /// [`Links::is_on`]
    has_relative_on: bool,
    existing: bool,
    branch: &'a str,
    full_branch: &'a str,
    target: Oid,
    changes: &'a [Change],
    /// Files of the tree that the sparse checkout leaves out: they get an entry and no file.
    left_out: &'a [Change],
    taken_over: &'a TakenOver,
    new_start: Option<&'a Start>,
    follows: Option<&'a Follows>,
    who: &'a Ident,
    reading: &'a Reading,
    from: &'a bring::From<'a>,
    round: bring::Round<'a>,
    cancel: &'a Cancel,
}

/// The new folder holds something that this call did not put there: the undo then takes only what is its own.
fn keep_what_others_made(path: &Path, journal: &mut Journal) {
    let others = std::fs::read_dir(path).is_ok_and(|mut found| found.any(|e| e.is_ok_and(|e| e.file_name() != ".git")));
    if others {
        (journal.made, journal.emptied) = (None, None);
        let _ = std::fs::remove_file(path.join(".git"));
    }
}

fn missing_parents(path: &Path) -> Vec<PathBuf> {
    let mut missing = Vec::new();
    let mut at = path.parent();
    while let Some(folder) = at {
        if folder.as_os_str().is_empty() || folder.exists() {
            break;
        }
        missing.push(folder.to_path_buf());
        at = folder.parent();
    }
    missing.reverse();
    missing
}

/// A named step of the build, where a test can make the file system refuse (`native_write::set_failpoint`).
fn step(name: &str) -> Result<()> {
    crate::native_write::failpoint(name)
        .map_err(|error| git_error(format!("fatal: could not make the worktree: {error}"), 128))
}

fn write(path: &Path, text: &str) -> Result<()> {
    crate::native_write::lock_file::write_whole(path, text.as_bytes(), None).map_err(|e| io_fatal(&e))
}

/// Everything that changes the disk; returns the admin folder and the working folder.
fn build(
    git: &Git,
    ctx: &Context,
    journal: &mut Journal,
    hooks: &mut HookSet,
    request: &BuildRequest<'_>,
) -> Result<(PathBuf, PathBuf)> {
    let BuildRequest { path, existing, branch, full_branch, target, who, cancel, .. } = *request;
    // the branch, then its settings
    if let Some(start) = request.new_start {
        // a configuration that cannot be read stops the call before the branch is made
        read_text(&ctx.common.join("config"))?;
        let announced = RefTransaction::creation(start.id, full_branch);
        announced.around(hooks, cancel, || {
            let reason = format!("branch: Created from {}", start.typed);
            identity::update_ref(&ctx.repo, full_branch, start.id, None, who, &reason).map_err(|e| match e.code() {
                ErrorCode::Exists => git_error(format!("fatal: a branch named '{branch}' already exists"), 255),
                _ => crate::native_write::fatal(&e),
            })
        })?;
        journal.branch = Some((full_branch.to_string(), start.id));
        if let Some(follows) = request.follows {
            step("add:settings")?;
            journal.settings = Some((branch.to_string(), Written::upstream(&ctx.common, ADD, branch, follows)?));
        }
    }
    cancel.check()?;
    // the admin folder
    let worktrees = ctx.common.join("worktrees");
    if !worktrees.exists() {
        sharing::create_folders(&worktrees).map_err(|e| io_fatal(&e))?;
    }
    let base = sanitized_name(&base_name(request.path_text));
    if base.is_empty() {
        return Err(unsupported_error(ADD, "the folder's name leaves nothing once it is made a reference name"));
    }
    let mut name = base.clone();
    let mut counter = 0u32;
    let admin = loop {
        let candidate = worktrees.join(&name);
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                counter += 1;
                name = format!("{base}{counter}");
            }
            Err(e) => return Err(io_fatal(&e)),
        }
    };
    journal.admin = Some(admin.clone());
    journal.at_work = at_work_in(ctx, &admin);
    // Git makes the (empty) `refs` folder of a linked worktree
    sharing::create_folders(&admin.join("refs")).map_err(|e| io_fatal(&e))?;
    let making = half_made::begin(&admin, request.path_text, full_branch).map_err(|e| io_fatal(&e))?;
    // Git's mark of a worktree that is still being made: a `git worktree prune` leaves it alone until the file goes
    write(&admin.join("locked"), "initializing\n")?;
    // the working folder
    for folder in missing_parents(path) {
        std::fs::create_dir(&folder).map_err(|e| io_fatal(&e))?;
        journal.folders.push(folder);
    }
    if existing {
        journal.emptied = Some(path.to_path_buf());
    } else {
        std::fs::create_dir(path).map_err(|e| io_fatal(&e))?;
        journal.made = Some(path.to_path_buf());
        sharing::folder_as_in(path, &ctx.common).map_err(|e| io_fatal(&e))?;
    }
    let links = Links::between(&written_path(&admin, ADD)?, &written_path(path, ADD)?, request.has_relative_on);
    links.turn_extension_on(ctx, ADD, &mut journal.left)?;
    step("add:links")?;
    write(&path.join(".git"), &links.dot_git)?;
    // (These two keep the mode of the umask in a shared repository, as with Git. They are never there empty: with an empty
    // `commondir`, which a kill between its making and its writing would leave, `git fsck`, `git gc` and `git worktree list` end
    // with an error in the whole repository.)
    for (name, text) in [("gitdir", links.gitdir), ("commondir", "../..\n".to_string())] {
        sharing::as_umask(|| crate::native_write::lock_file::write_whole(&admin.join(name), text.as_bytes(), None))
            .map_err(|e| io_fatal(&e))?;
    }
    step("add:taken-over")?;
    request.taken_over.write(&admin).map_err(|e| io_fatal(&e))?;
    // (Git asks about HEAD before there is a file, too)
    RefTransaction::symbolic(Format::of_id(target), full_branch.as_bytes(), "HEAD")
        .around(hooks, cancel, || write(&admin.join("HEAD"), &format!("ref: {full_branch}\n")))?;
    step("add:checkout")?;
    cancel.check()?;
    // the files and the index, under an `index.lock` of ours: nobody else's index write is overwritten, and a failure or
    // a kill leaves no half-written index (the lock file is all that is left, as with Git)
    let mut txn = IndexTxn::begin(path, ADD)?;
    request.taken_over.hold_in(&txn.repo, ADD)?;
    // (An object that is damaged, or has gone since the look ahead: what was made is taken back, and it all begins again with
    // the download.)
    let proof = bring::listed(request.reading, request.from, request.round, || {
        worktree_guard::prove_first_checkout(
            git,
            &txn.repo,
            &txn.index,
            (request.changes, request.left_out),
            ADD,
            DURING,
            Some(request.reading),
        )
    });
    let proof = match proof {
        Ok(proof) => proof,
        Err(error) => {
            keep_what_others_made(path, journal);
            return Err(error);
        }
    };
    // (refused before anything was made; the settings may have changed since)
    if let Some(path) = proof.stored.first().map(|(path, ..)| path).or(proof.undecided.first()) {
        return Err(unsupported_error(ADD, format!("how {path} is converted could not be told; nothing was changed")));
    }
    let applied = worktree_writer::apply(proof.token, &txn.repo, &mut txn.index)
        // (also when files were written by then: the journal takes them back with everything else)
        .map_err(|stopped| stopped.unchanged(git_error(format!("fatal: {}", stopped.cause), 128)))?;
    if let Some(first) = applied.failed.first() {
        let more = applied.failed.len() - 1;
        let more = if more == 0 { String::new() } else { format!(" (and {more} more)") };
        return Err(git_error(format!("fatal: {first}{more}"), 128));
    }
    // (of names that differ only in capitals such a disk holds one: the others read as changed, as with Git)
    txn.add_trusted(&applied.entries).map_err(|e| crate::native_write::fatal(&e))?;
    let left_out =
        request.left_out.iter().filter_map(|change| Some(entry_without_stat(&change.path, change.new?, true)));
    let left_out: Vec<git2::IndexEntry> = left_out.collect();
    txn.add_trusted(&left_out).map_err(|e| crate::native_write::fatal(&e))?;
    txn.mark_fresh(applied.written);
    txn.write_tree().map_err(|e| crate::native_write::fatal(&e))?;
    txn.index.write().map_err(|e| crate::native_write::fatal(&e))?;
    // libgit2 lists the cache-tree's subfolders in tree order, Git by name length first: the locked copy is reordered
    // and read back (libgit2 keeps the order it reads), and only then does it replace the index
    if let Some(copy) = txn.index.path().map(Path::to_path_buf) {
        crate::cache_tree::reorder(&copy, Format::of_id(target)).map_err(|e| io_fatal(&e))?;
        txn.index.read(true).map_err(|e| crate::native_write::fatal(&e))?;
    }
    step("add:index")?;
    txn.commit().map_err(|e| crate::native_write::fatal(&e))?;
    // ORIG_HEAD and HEAD's reflog, as `reset --hard` leaves them
    write(&admin.join("ORIG_HEAD"), &format!("{target}\n"))?;
    let logs = admin.join("logs");
    sharing::create_folders(&logs).map_err(|e| io_fatal(&e))?;
    let first = reflog_line(zero_beside(target), target, who, None);
    let second = reflog_line(target, target, who, Some("reset: moving to HEAD"));
    write(&logs.join("HEAD"), &format!("{first}{second}"))?;
    std::fs::remove_file(admin.join("locked")).map_err(|e| io_fatal(&e))?;
    making.end();
    Ok((admin, path.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::{ADD, Context, Links};
    use git2::Repository;

    /// The extension goes with the setting, not with the paths. (Beside Git, on a machine with two drives:
    /// `a_worktree_on_another_drive_or_a_share_has_the_files_of_git`.)
    #[test]
    fn with_the_setting_on_the_extension_is_written_for_whole_paths_too() {
        let root = std::env::temp_dir().join(format!("sgd-links-{}", std::process::id()));
        for (folder, is_on, gitdir) in [
            ("C:/t", true, "../../../../t/.git\n"),
            ("D:/t", true, "D:/t/.git\n"),
            ("//one/a/t", true, "//one/a/t/.git\n"),
            ("C:/t", false, "C:/t/.git\n"),
            ("D:/t", false, "D:/t/.git\n"),
        ] {
            let repo = Repository::init_bare(&root).unwrap();
            let ctx = Context { common: root.clone(), repo, ignorecase: false };
            let config = || std::fs::read_to_string(root.join("config")).unwrap();
            let (before, mut left) = (config(), Vec::new());
            let links = Links::between("C:/m/.git/worktrees/t", folder, is_on);
            links.turn_extension_on(&ctx, ADD, &mut left).unwrap();
            let after = config();
            drop(ctx);
            std::fs::remove_dir_all(&root).unwrap();
            assert_eq!(links.gitdir, gitdir, "{folder}");
            let is_said = after.contains("repositoryformatversion = 1") && after.contains("relativeWorktrees = true");
            assert_eq!((is_said, after != before, left.len()), (is_on, is_on, usize::from(is_on)), "{folder}: {after}");
        }
    }
}
