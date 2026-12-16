//! `git worktree add`, `lock`, `unlock` and `move` without a Git program.
//!
//! What Git does, and this does with it (the oracle tests in `tests/native_worktree_*.rs` compare the whole Git folder
//! of two copies of one repository, with times masked):
//! - **add** makes `worktrees/<id>/` in the common folder (`<id>` is the folder's name made a valid reference
//!   component, with a number appended while the name is taken) holding `gitdir` (the working folder's `.git` file, as a
//!   real path with `/`), `commondir` (`../..`), `HEAD`, `ORIG_HEAD`, `index` and `logs/HEAD`, and `<folder>/.git`
//!   (`gitdir: <the admin folder>`). HEAD's reflog gets one line without a message and, for a branch, `reset: moving to
//!   HEAD`. A new branch is made first (`branch: Created from <start>`), with `branch.<name>.remote` and `.merge` when
//!   the start is a remote-tracking branch and `branch.autoSetupMerge` is not `false`.
//! - **lock** writes `locked` (the reason and a newline, or nothing); **unlock** removes it; both refuse the main
//!   worktree, and a lock that is, or is not, there.
//! - **move** renames the folder and rewrites `gitdir`; a destination that is an existing folder receives the worktree
//!   inside it.
//!
//! Before anything is created this refuses, by name, what it does not reproduce: a filter, `working-tree-encoding` or
//! LFS path in the tree to check out, `core.sparseCheckout`, `extensions.worktreeConfig`,
//! `worktree.useRelativePaths`, an active `reference-transaction` or `post-index-change` hook, a tag of the branch's
//! name, a start point that needs tracking rules beyond the plain remote-tracking one. A failure at any step removes
//! exactly what this call created (Git leaves the new branch behind when the folder is refused; this does not).
//! `post-checkout` runs in the new folder as Git runs it (no `GIT_DIR`), and a failing one is reported after the
//! worktree is complete, never rolled back.

use crate::Git;
use crate::cancel::Cancel;
use crate::model::{RepositoryLocation, Worktree};
use crate::native_write::checkout_guards::{self, Change};
use crate::native_write::guards::{self, BranchVerb, branch_in_use_error, branch_uses};
use crate::native_write::hooks::{HookFailed, HookSet, Strength};
use crate::native_write::identity::{self, Ident};
use crate::native_write::index_txn::IndexTxn;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{ErrorCode, Oid, Repository};
use std::path::{Path, PathBuf};

const ADD: &str = "create a worktree";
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

/// A path that does not exist (any more) as the system would spell it: its nearest existing parent resolved (long
/// names, links), the rest as written.
fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let full = crate::process::full_path(path);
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
            let Ok(gitdir) = std::fs::read_to_string(entry.path().join("gitdir")) else { continue };
            let line = gitdir.lines().next().unwrap_or("").trim_end();
            let path = line.strip_suffix("/.git").unwrap_or(line).to_string();
            found.push(Registered { admin: entry.path(), path, main: false });
        }
    }
    found
}

pub(crate) fn find<'a>(ctx: &Context, all: &'a [Registered], arg: &str) -> Option<&'a Registered> {
    let wanted = real_text(Path::new(arg));
    all.iter().find(|r| same_place(&real_text(Path::new(&r.path)), &wanted, ctx.ignorecase))
}

pub(crate) fn lock_reason(admin: &Path) -> Option<String> {
    let bytes = std::fs::read(admin.join("locked")).ok()?;
    Some(String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']).to_string())
}

/// Git's `check_candidate_path`, after "already exists": `path` is the folder of a registered worktree (whose folder is
/// missing), locked or not, and `command` is what Git's message tells to override with.
fn refuse_registered(ctx: &Context, all: &[Registered], path_text: &str, command: &str) -> Result<()> {
    let Some(known) = find(ctx, all, path_text) else { return Ok(()) };
    if known.main {
        return Err(git_error(format!("fatal: '{path_text}' already exists"), 128));
    }
    Err(match lock_reason(&known.admin) {
        Some(_) => git_error(
            format!(
                "fatal: '{path_text}' is a missing but locked worktree;\nuse '{command} -f -f' to override, or 'unlock' and 'prune' or 'remove' to clear"
            ),
            128,
        ),
        None => git_error(
            format!(
                "fatal: '{path_text}' is a missing but already registered worktree;\nuse '{command} -f' to override, or 'prune' or 'remove' to clear"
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
    let Some(found) = find(&ctx, &all, &arg) else {
        return Err(git_error(format!("fatal: '{arg}' is not a working tree"), 128));
    };
    if found.main {
        return Err(git_error("fatal: The main working tree cannot be locked or unlocked", 128));
    }
    if let Some(existing) = lock_reason(&found.admin) {
        return Err(lock_error_text("is already locked", &arg, &existing));
    }
    let content = reason.map(|r| format!("{r}\n")).unwrap_or_default();
    std::fs::write(found.admin.join("locked"), content).map_err(|e| io_fatal(&e))
}

pub(crate) fn unlock(git: &Git, location: &RepositoryLocation, worktree: &Worktree) -> Result<()> {
    let ctx = context(git, location, LOCK)?;
    let arg = worktree.path.to_string_lossy().into_owned();
    let all = registered(&ctx);
    let Some(found) = find(&ctx, &all, &arg) else {
        return Err(git_error(format!("fatal: '{arg}' is not a working tree"), 128));
    };
    if found.main {
        return Err(git_error("fatal: The main working tree cannot be locked or unlocked", 128));
    }
    if lock_reason(&found.admin).is_none() {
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
    let Some(found) = find(&ctx, &all, &arg) else {
        return Err(git_error(format!("fatal: '{arg}' is not a working tree"), 128));
    };
    if found.main {
        return Err(git_error(format!("fatal: '{arg}' is a main working tree"), 128));
    }
    let mut target = destination.to_string_lossy().into_owned();
    if destination.is_dir() {
        let name = arg.trim_end_matches(['/', '\\']);
        let Some(at) = name.rfind(['/', '\\']) else {
            return Err(git_error(format!("fatal: could not figure out destination name from '{arg}'"), 128));
        };
        target = format!("{}{}", target.trim_end_matches(['/', '\\']), &name[at..]);
    }
    // Git's `check_candidate_path`: an existing folder is in the way unless it is empty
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
        return Err(git_error(
            format!(
                "fatal: validation failed, cannot move working tree: '{}' does not exist",
                source.join(".git").display()
            )
            .replace('\\', "/"),
            128,
        ));
    }
    if let Some(reason) = lock_reason(&found.admin) {
        let tail = if reason.is_empty() {
            "cannot move a locked working tree;\nuse 'move -f -f' to override or unlock first".to_string()
        } else {
            format!(
                "cannot move a locked working tree, lock reason: {reason}\nuse 'move -f -f' to override or unlock first"
            )
        };
        return Err(git_error(format!("fatal: {tail}"), 128));
    }
    refuse_submodules(&found.admin, &source, MOVE)?;
    if let Some(parent) = Path::new(&target).parent().filter(|p| !p.as_os_str().is_empty()) {
        // Git does not create the destination's parents
        if !parent.is_dir() {
            return Err(git_error(
                format!("fatal: failed to move '{arg}' to '{target}': No such file or directory"),
                128,
            ));
        }
    }
    std::fs::rename(&source, &target)
        .map_err(|e| git_error(format!("fatal: failed to move '{arg}' to '{target}': {}", clean_os(&e)), 128))?;
    let gitdir = found.admin.join("gitdir");
    let before = std::fs::read(&gitdir).ok();
    let written = std::fs::write(&gitdir, format!("{}/.git\n", real_text(Path::new(&target))));
    if let Err(error) = written {
        // put everything back: a half-moved worktree would be found by neither name
        let _ = std::fs::rename(&target, &source);
        if let Some(before) = before {
            let _ = std::fs::write(&gitdir, before);
        }
        return Err(io_fatal(&error));
    }
    Ok(())
}

pub(crate) fn clean_os(error: &std::io::Error) -> String {
    let text = error.to_string();
    // "No such file or directory (os error 2)" -> Git's strerror text
    text.split(" (os error").next().unwrap_or(&text).to_string()
}

/// `validate_no_submodules`: a worktree with a checked-out submodule is neither moved nor removed.
///
/// Git looks at `<admin>/modules` first (the Git directories of the submodules, kept after a deinitialisation too), then
/// at the index. An index that is there but that this engine cannot read does not say "no submodules": the move is
/// refused, with nothing changed. No index at all has none.
pub(crate) fn refuse_submodules(admin: &Path, folder: &Path, operation: &str) -> Result<()> {
    const MESSAGE: &str = "fatal: working trees containing submodules cannot be moved or removed";
    if admin.join("modules").is_dir() {
        return Err(git_error(MESSAGE, 128));
    }
    let file = admin.join("index");
    let index = match git2::Index::open(&file) {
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
            let relative = String::from_utf8_lossy(&entry.path).into_owned();
            if folder.join(&relative).join(".git").exists() {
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
    /// `refs/remotes/<remote>/...` when the start is one.
    remote_ref: Option<String>,
}

/// Git's `sanitize_refname_component` for the folder's name.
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
    branch: Option<(String, Oid)>,
    config_section_of: Option<String>,
    /// The config file as it was before the branch's settings were set.
    config_before: Option<String>,
    /// The config file right after our settings were set: when an undo finds the file still so, nobody else touched it.
    config_after: Option<String>,
    /// The settings this call wrote (`remote`, `merge`, and their values): all that an undo may take out of a file
    /// somebody else has changed since.
    config_set: Vec<(String, String)>,
}

impl Journal {
    /// Takes back what this call made. Returns what it could not take back because somebody else changed it since
    /// (named for the error that is shown).
    fn undo(&mut self, ctx: &Context, common_config: &Path) -> Vec<String> {
        let mut notes = Vec::new();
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
        if let Some(admin) = self.admin.take() {
            let _ = std::fs::remove_dir_all(&admin);
            let parent = admin.parent().map(Path::to_path_buf);
            if let Some(parent) = parent
                && std::fs::read_dir(&parent).is_ok_and(|mut e| e.next().is_none())
            {
                let _ = std::fs::remove_dir(&parent);
            }
        }
        if let Some(name) = self.config_section_of.take() {
            let before = self.config_before.take();
            let after = self.config_after.take();
            let ours: Vec<(&str, &str)> =
                self.config_set.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
            let _ = crate::native_write::config_text::edit_config(
                common_config.parent().unwrap_or(common_config),
                ADD,
                |text| crate::native_write::config_text::restore_branch_sections(text, &before, &after, &name, &ours),
            );
            // a value of ours that somebody else changed was kept: say so
            if let Ok(now) = std::fs::read_to_string(common_config) {
                notes.extend(crate::native_write::config_text::changed_by_others(&now, &name, &ours));
            }
        }
        if let Some((full, id)) = self.branch.take() {
            if ctx.repo.find_reference(&full).ok().and_then(|r| r.target()) == Some(id) {
                let _ = crate::native_write::refs::delete_ref(&ctx.repo, &full, id, ADD);
            }
            let log = ctx.common.join("logs").join(&full);
            let _ = std::fs::remove_file(&log);
            let stop = ctx.common.join("logs").join("refs").join("heads");
            let mut at = log.parent().map(Path::to_path_buf);
            while let Some(folder) = at {
                if folder == stop || !folder.starts_with(&stop) || std::fs::remove_dir(&folder).is_err() {
                    break;
                }
                at = folder.parent().map(Path::to_path_buf);
            }
        }
        notes
    }
}

/// `error` with a sentence added to what is shown (a Git-worded error keeps its exit code).
fn with_note(error: anyhow::Error, note: &str) -> anyhow::Error {
    match error.downcast_ref::<crate::GitError>() {
        Some(git) => git_error(format!("{}\n\n{note}", git.message), git.exit_code),
        None => error.context(note.to_string()),
    }
}

fn refuse_unreproduced(git: &Git, ctx: &Context, mut hooks: HookSet) -> Result<HookSet> {
    let config = ctx.repo.config()?;
    guards::refuse_valueless(
        &config,
        ADD,
        &[
            "core.sparsecheckout",
            "extensions.worktreeconfig",
            "worktree.userelativepaths",
            "branch.autosetupmerge",
            "branch.autosetuprebase",
        ],
    )?;
    guards::refuse_sparse_checkout(&ctx.repo, ADD)?;
    for (key, name) in [
        ("extensions.worktreeconfig", "extensions.worktreeConfig"),
        ("worktree.userelativepaths", "worktree.useRelativePaths"),
    ] {
        if config.get_bool(key).unwrap_or(false) {
            return Err(unsupported_error(
                ADD,
                format!("{name} is on, which is not reproduced yet; nothing was changed"),
            ));
        }
    }
    for hook in ["reference-transaction", "post-index-change"] {
        if hooks.is_active(hook) {
            return Err(unsupported_error(
                ADD,
                format!(
                    "the {hook} hook is active, and Git would run it several times while it makes a worktree; nothing was changed"
                ),
            ));
        }
    }
    hooks.ensure_runnable(ADD, &["post-checkout"])?;
    let _ = git;
    Ok(hooks)
}

/// The start point's commit; Git's "invalid reference" when it names none.
fn resolve_start(repo: &Repository, typed: &str) -> Result<Start> {
    let invalid = || git_error(format!("fatal: invalid reference: {typed}"), 128);
    let (object, reference) = repo.revparse_ext(typed).map_err(|_| invalid())?;
    let commit = object.peel_to_commit().map_err(|_| invalid())?;
    let remote_ref =
        reference.and_then(|r| r.name().ok().map(str::to_string)).filter(|name| name.starts_with("refs/remotes/"));
    Ok(Start { id: commit.id(), typed: typed.to_string(), remote_ref })
}

/// The remote a tracking branch belongs to and the branch of that remote it follows, by the remotes' fetch rules.
fn tracking_for(repo: &Repository, tracking_ref: &str) -> Result<Option<(String, String)>> {
    let remotes = repo.remotes().map_err(|e| crate::native_write::fatal(&e))?;
    let mut matches: Vec<(String, String)> = Vec::new();
    for remote in (0..remotes.len()).filter_map(|at| remotes.get(at).ok().flatten()) {
        let Ok(found) = repo.find_remote(remote) else { continue };
        for spec in found.refspecs() {
            if spec.direction() != git2::Direction::Fetch {
                continue;
            }
            let (Ok(src), Ok(dst)) = (spec.src(), spec.dst()) else { continue };
            if let (Some(src_prefix), Some(dst_prefix)) = (src.strip_suffix('*'), dst.strip_suffix('*'))
                && let Some(rest) = tracking_ref.strip_prefix(dst_prefix)
            {
                matches.push((remote.to_string(), format!("{src_prefix}{rest}")));
            } else if dst == tracking_ref {
                matches.push((remote.to_string(), src.to_string()));
            }
        }
    }
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.pop()),
        _ => Err(unsupported_error(
            ADD,
            format!(
                "more than one remote's fetch rules map {tracking_ref}, so what the new branch follows is not clear; nothing was changed"
            ),
        )),
    }
}

fn zero_id() -> Oid {
    Oid::ZERO_SHA1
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
) -> Result<()> {
    cancel.check()?;
    let ctx = context(git, location, ADD)?;
    let hooks = refuse_unreproduced(git, &ctx, HookSet::locate(git, &ctx.repo))?;
    let mut hooks = hooks;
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
            return Err(git_error(
                format!(
                    "fatal: '{branch}' is not a valid branch name\nhint: See `man git check-ref-format`\nhint: Disable this message with \"git config advice.refSyntax false\""
                ),
                255,
            ));
        }
        if ctx.repo.find_reference(&full_branch).is_ok() {
            return Err(git_error(format!("fatal: a branch named '{branch}' already exists"), 255));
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
        let uses = branch_uses(&ctx.repo, branch, true);
        if !uses.is_empty() {
            return Err(branch_in_use_error(&uses, branch, BranchVerb::Switch));
        }
    }

    // the tree: what would be converted is refused before anything is made
    let commit = ctx.repo.find_commit(target).map_err(|e| crate::native_write::fatal(&e))?;
    let tree = commit.tree().map_err(|e| crate::native_write::fatal(&e))?;
    let changes: Vec<Change> = checkout_guards::changes(&ctx.repo, None, &tree)?;
    refuse_conversions(&ctx.repo, git, &changes)?;
    let tracking = match new_start.as_ref().and_then(|s| s.remote_ref.as_deref()) {
        Some(tracking_ref) => tracking_setting(&ctx.repo, tracking_ref)?,
        None => None,
    };
    let who = identity::reflog_committer(git, &ctx.repo.config()?, None);
    cancel.check()?;

    // nothing has been touched so far
    let common_config = ctx.common.join("config");
    let mut journal = Journal::default();
    // A panic in the build (a bug, or a library that fails) undoes what was made too, then goes on unwinding to
    // whoever reports it: a half-made worktree is not left behind with its "initializing" mark.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        build(
            git,
            &ctx,
            &mut journal,
            &BuildRequest {
                path,
                path_text: &path_text,
                existing,
                branch,
                full_branch: &full_branch,
                target,
                new_start: new_start.as_ref(),
                tracking: tracking.as_ref(),
                who: &who,
                cancel,
            },
        )
    }));
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(panic) => {
            journal.undo(&ctx, &common_config);
            std::panic::resume_unwind(panic);
        }
    };
    let (admin, work) = match outcome {
        Ok(done) => done,
        Err(error) => {
            let notes = journal.undo(&ctx, &common_config);
            return Err(if notes.is_empty() {
                error
            } else {
                with_note(
                    error,
                    &format!("Left in the configuration, because another program changed it: {}.", notes.join("; ")),
                )
            });
        }
    };
    // post-checkout, in the new folder, as Git runs it
    let _ = admin;
    let mut hook_set = HookSet::locate(git, &Repository::open(&work).map_err(|e| crate::native_write::fatal(&e))?);
    hook_set.omit_git_dir();
    let run = hook_set.run(
        "post-checkout",
        &[zero_id().to_string(), target.to_string(), "1".into()],
        None,
        &[],
        Strength::Reports,
        &Cancel::new(),
    );
    let _ = &mut hooks;
    match run {
        Ok(Some(run)) if run.code != 0 => {
            Err(anyhow::Error::new(HookFailed { hook: "post-checkout".into(), code: run.code, output: run.output }))
        }
        Ok(_) => Ok(()),
        Err(error) => Err(error),
    }
}

fn refuse_conversions(repo: &Repository, git: &Git, changes: &[Change]) -> Result<()> {
    for change in changes.iter().filter(|c| c.path.ends_with(".gitattributes")) {
        for (id, _) in [change.old, change.new].into_iter().flatten() {
            let named = repo
                .find_blob(id)
                .map(|blob| {
                    let text = String::from_utf8_lossy(blob.content());
                    text.contains("filter") || text.contains("working-tree-encoding")
                })
                .unwrap_or(false);
            if named {
                return Err(unsupported_error(
                    ADD,
                    format!(
                        "{} names a filter or working-tree-encoding attribute (Git LFS, a clean/smudge filter or a text encoding), which is not applied yet; nothing was changed",
                        change.path
                    ),
                ));
            }
        }
    }
    let index = git2::Index::new().map_err(|e| crate::native_write::fatal(&e))?;
    refuse_filtered_add(git, repo, &index, changes)
}

/// The files a new worktree writes are converted by the rules of the target (read the way checkout reads them: the
/// index being built first, then the working file); any naming a conversion, or any attribute that cannot be read,
/// refuses the add. (Formerly `guards::refuse_filtered_switch`, which the switch no longer uses.)
fn refuse_filtered_add(git: &Git, repo: &Repository, index: &git2::Index, changes: &[Change]) -> Result<()> {
    use crate::native_patch::attributes::ReadOrder;
    use crate::native_write::guards::{FilterCheck, IndexView, refuse_named};
    let regular = |entry: Option<(Oid, u32)>| entry.is_some_and(|(_, mode)| mode & 0o170000 == 0o100000);
    let written = FilterCheck::new(git, repo, ADD, ReadOrder::IndexThenFile)?;
    let after = IndexView::after_switch(repo, index, changes);
    let mut found = Vec::new();
    for change in changes.iter().filter(|change| regular(change.new)) {
        let resolved =
            written.resolve(&change.path, &after).map_err(|d| crate::native_write::guards::undecided(ADD, &d))?;
        if ["filter", "working-tree-encoding"]
            .iter()
            .any(|name| matches!(resolved.get(name), crate::native_patch::attributes::Setting::Value(_)))
        {
            found.push(change.path.clone());
        }
    }
    refuse_named(ADD, &found)
}

/// `branch.autoSetupMerge`: what the new branch follows when it starts at a remote-tracking branch.
fn tracking_setting(repo: &Repository, tracking_ref: &str) -> Result<Option<(String, String)>> {
    let config = repo.config()?;
    match config.get_string("branch.autosetupmerge").ok().map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("true") | Some("yes") | Some("on") | Some("1") => {}
        Some("false") | Some("no") | Some("off") | Some("0") => return Ok(None),
        Some(other) => {
            return Err(unsupported_error(
                ADD,
                format!("branch.autoSetupMerge is {other}, which is not reproduced yet; nothing was changed"),
            ));
        }
    }
    let found = tracking_for(repo, tracking_ref)?;
    if found.is_some()
        && let Ok(value) = config.get_string("branch.autosetuprebase")
        && !value.eq_ignore_ascii_case("never")
    {
        return Err(unsupported_error(
            ADD,
            format!(
                "branch.autoSetupRebase is {value}, so Git would also set branch.<name>.rebase; that is not done yet"
            ),
        ));
    }
    Ok(found)
}

struct BuildRequest<'a> {
    path: &'a Path,
    path_text: &'a str,
    existing: bool,
    branch: &'a str,
    full_branch: &'a str,
    target: Oid,
    new_start: Option<&'a Start>,
    tracking: Option<&'a (String, String)>,
    who: &'a Ident,
    cancel: &'a Cancel,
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

/// Puts the subfolders of the index's cache-tree extension (TREE) in the order Git writes them (`subtree_name_cmp`:
/// the shorter name first, then by bytes; libgit2 keeps the order of the tree objects) and renews the checksum, so
/// that the new worktree's index is the file `git worktree add` leaves. Anything it does not understand leaves the
/// file as libgit2 wrote it: the cache-tree is an optimisation, never read for its answers.
fn reorder_cache_tree(index: &Path) {
    use sha1::{Digest, Sha1};
    struct Node {
        name: Vec<u8>,
        counts: Vec<u8>,
        id: Option<[u8; 20]>,
        children: Vec<Node>,
    }
    fn parse(bytes: &[u8], at: &mut usize) -> Option<Node> {
        let nul = bytes.get(*at..)?.iter().position(|b| *b == 0)? + *at;
        let name = bytes[*at..nul].to_vec();
        let newline = bytes.get(nul + 1..)?.iter().position(|b| *b == b'\n')? + nul + 1;
        let counts = bytes[nul + 1..newline].to_vec();
        let text = std::str::from_utf8(&counts).ok()?;
        let (entries, subtrees) = text.split_once(' ')?;
        let (entries, subtrees): (i64, usize) = (entries.parse().ok()?, subtrees.parse().ok()?);
        *at = newline + 1;
        let id = if entries >= 0 {
            let id: [u8; 20] = bytes.get(*at..*at + 20)?.try_into().ok()?;
            *at += 20;
            Some(id)
        } else {
            None
        };
        let mut children = Vec::new();
        for _ in 0..subtrees {
            children.push(parse(bytes, at)?);
        }
        Some(Node { name, counts, id, children })
    }
    fn write(node: &mut Node, out: &mut Vec<u8>) {
        out.extend_from_slice(&node.name);
        out.push(0);
        out.extend_from_slice(&node.counts);
        out.push(b'\n');
        if let Some(id) = node.id {
            out.extend_from_slice(&id);
        }
        node.children.sort_by(|a, b| (a.name.len(), &a.name).cmp(&(b.name.len(), &b.name)));
        for child in &mut node.children {
            write(child, out);
        }
    }
    let Ok(mut bytes) = std::fs::read(index) else { return };
    if bytes.len() < 32 + 8 {
        return;
    }
    let end = bytes.len() - 20;
    // the TREE extension: the last one, ending where the checksum starts
    let Some(start) = (12..end.saturating_sub(7)).rev().find(|&at| {
        &bytes[at..at + 4] == b"TREE"
            && u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize + at + 8 == end
    }) else {
        return;
    };
    let mut at = start + 8;
    let Some(mut root) = parse(&bytes, &mut at) else { return };
    if at != end {
        return;
    }
    let mut out = Vec::with_capacity(end - start - 8);
    write(&mut root, &mut out);
    if out.len() != end - start - 8 {
        return;
    }
    bytes[start + 8..end].copy_from_slice(&out);
    let sum = Sha1::digest(&bytes[..end]);
    bytes[end..].copy_from_slice(&sum);
    let _ = std::fs::write(index, &bytes);
}

/// A named step of the build, where a test can make the file system refuse (`native_write::set_failpoint`).
fn step(name: &str) -> Result<()> {
    crate::native_write::failpoint(name)
        .map_err(|error| git_error(format!("fatal: could not make the worktree: {error}"), 128))
}

fn write(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).map_err(|e| io_fatal(&e))
}

/// Everything that changes the disk; returns the admin folder and the working folder.
fn build(git: &Git, ctx: &Context, journal: &mut Journal, request: &BuildRequest<'_>) -> Result<(PathBuf, PathBuf)> {
    let _ = git;
    let BuildRequest { path, existing, branch, full_branch, target, who, cancel, .. } = *request;
    // the branch, then its settings
    if let Some(start) = request.new_start {
        identity::update_ref(
            &ctx.repo,
            full_branch,
            start.id,
            None,
            who,
            &format!("branch: Created from {}", start.typed),
        )
        .map_err(|e| match e.code() {
            ErrorCode::Exists => git_error(format!("fatal: a branch named '{branch}' already exists"), 255),
            _ => crate::native_write::fatal(&e),
        })?;
        journal.branch = Some((full_branch.to_string(), start.id));
        if let Some((remote, merge)) = request.tracking {
            let mut config =
                git2::Config::open(&ctx.common.join("config")).map_err(|e| crate::native_write::fatal(&e))?;
            journal.config_before = std::fs::read_to_string(ctx.common.join("config")).ok();
            journal.config_section_of = Some(branch.to_string());
            journal.config_set = vec![("remote".into(), remote.to_string()), ("merge".into(), merge.to_string())];
            config.set_str(&format!("branch.{branch}.remote"), remote).map_err(|e| crate::native_write::fatal(&e))?;
            config.set_str(&format!("branch.{branch}.merge"), merge).map_err(|e| crate::native_write::fatal(&e))?;
            journal.config_after = std::fs::read_to_string(ctx.common.join("config")).ok();
        }
    }
    cancel.check()?;
    // the admin folder
    let worktrees = ctx.common.join("worktrees");
    if !worktrees.exists() {
        std::fs::create_dir(&worktrees).map_err(|e| io_fatal(&e))?;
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
    // Git makes the (empty) `refs` folder of a linked worktree
    std::fs::create_dir(admin.join("refs")).map_err(|e| io_fatal(&e))?;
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
    }
    let work_text = real_text(path);
    let admin_text = real_text(&admin);
    write(&path.join(".git"), &format!("gitdir: {admin_text}\n"))?;
    write(&admin.join("gitdir"), &format!("{work_text}/.git\n"))?;
    write(&admin.join("commondir"), "../..\n")?;
    write(&admin.join("HEAD"), &format!("ref: {full_branch}\n"))?;
    step("add:checkout")?;
    cancel.check()?;
    // the files and the index, under an `index.lock` of ours: nobody else's index write is overwritten, and a failure or
    // a kill leaves no half-written index (the lock file is all that is left, as with Git)
    let mut txn = IndexTxn::begin(path, ADD)?;
    {
        let commit = txn.repo.find_commit(target).map_err(|e| crate::native_write::fatal(&e))?;
        let mut options = git2::build::CheckoutBuilder::new();
        options.force();
        txn.repo.checkout_tree(commit.as_object(), Some(&mut options)).map_err(|e| crate::native_write::fatal(&e))?;
    }
    txn.index.write_tree().map_err(|e| crate::native_write::fatal(&e))?;
    txn.index.write().map_err(|e| crate::native_write::fatal(&e))?;
    // libgit2 lists the cache-tree's subfolders in tree order, Git by name length first: the locked copy is reordered
    // and read back (libgit2 keeps the order it reads), and only then does it replace the index
    if let Some(copy) = txn.index.path().map(Path::to_path_buf) {
        reorder_cache_tree(&copy);
        txn.index.read(true).map_err(|e| crate::native_write::fatal(&e))?;
    }
    step("add:index")?;
    txn.commit().map_err(|e| crate::native_write::fatal(&e))?;
    // ORIG_HEAD and HEAD's reflog, as `reset --hard` leaves them
    write(&admin.join("ORIG_HEAD"), &format!("{target}\n"))?;
    let logs = admin.join("logs");
    std::fs::create_dir_all(&logs).map_err(|e| io_fatal(&e))?;
    let first = reflog_line(zero_id(), target, who, None);
    let second = reflog_line(target, target, who, Some("reset: moving to HEAD"));
    write(&logs.join("HEAD"), &format!("{first}{second}"))?;
    std::fs::remove_file(admin.join("locked")).map_err(|e| io_fatal(&e))?;
    Ok((admin, path.to_path_buf()))
}
