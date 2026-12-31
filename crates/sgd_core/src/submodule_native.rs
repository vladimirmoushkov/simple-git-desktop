//! `git submodule init`, `update --init --recursive`, `update --recursive` and `sync --recursive` without a Git
//! program, for a submodule that is not in the working folder yet (and for the ones that are, as long as nothing in
//! their folder has to change). What these commands write is decided by Git, and is reproduced here, in Git's order:
//!
//! 1. `init` writes `submodule.<name>.active`, then `.url` (a relative address resolved against the remote of the
//!    superproject), then `.update`, each only when it is not set yet. A failure leaves what was written, as Git does.
//! 2. `update` clones what is not populated into `.git/modules/<name>` (`submodule_clone`), detached at the recorded
//!    commit. A submodule whose folder already has its `.git` is left alone when it is at the recorded commit.
//! 3. `sync` copies the address from `.gitmodules` into `submodule.<name>.url` and into the remote of the submodule.
//!
//! What this engine does not do is refused, by name, before the first write: a submodule that must move to another
//! commit while its folder has files (that is the second half of the work: it writes through the worktree guard),
//! an `update` that rebases, merges or runs a command, and paths with wildcards.

use crate::Git;
use crate::cancel::Cancel;
use crate::config_value::{self, Choose as _, Unusable};
use crate::errors::git_error;
use crate::model::RepositoryLocation;
use crate::native_write::config::{ConfigScope, set_config};
use crate::native_write::hooks::HookSet;
use crate::other_repository::{self, NotOpened};
use crate::paths::full_path;
use crate::progress::Progress;
use crate::submodule_clone::{Created, Place};
use crate::submodule_config::{
    Entry, Modules, Recorded, Strategy, is_relative_url, recorded_gitmodules, unsupported, up_path,
};
use crate::submodule_folder::SubmoduleFolder;
use crate::submodule_in_use::InUse;
use crate::submodules::submodule_path;
use anyhow::Result;
use git2::{Config, Oid, Repository};
use std::path::{Path, PathBuf};

const GITLINK: u32 = 0o160000;

/// What a call is doing, passed down the recursion.
struct Call<'a> {
    progress: Option<&'a dyn Fn(Progress)>,
    cancel: &'a Cancel,
    /// `update --init`: register what is not registered, and clone it.
    init: bool,
    /// What the file writer could not do (a file that is left unwritten), named for the person: Git prints them and
    /// goes on, and so does the update; they are the update's last word.
    notices: std::cell::RefCell<Vec<String>>,
    /// The names that the clones left out (no reference can have them): nothing of the update is missing for it.
    left_out: std::cell::RefCell<Vec<String>>,
}

impl<'a> Call<'a> {
    fn new(progress: Option<&'a dyn Fn(Progress)>, cancel: &'a Cancel, init: bool) -> Call<'a> {
        Call { progress, cancel, init, notices: Default::default(), left_out: Default::default() }
    }

    fn note(&self, notices: Vec<String>) {
        self.notices.borrow_mut().extend(notices);
    }

    /// The person asked for the submodule at `link`, and it stays as it is, as with Git: that is said.
    fn note_unused(&self, link: &Link, is_active: bool) {
        if !is_active {
            self.left_out.borrow_mut().push(format!(
                "{} was left as it was, because it is not in use: submodule.active, or a setting of its own, leaves it out",
                link.path
            ));
        }
    }

    /// The end of an update that ran through: the names left out, or the error that names the files not written.
    fn finished(self) -> Result<Vec<String>> {
        let (notices, left_out) = (self.notices.take(), self.left_out.take());
        if notices.is_empty() {
            return Ok(left_out);
        }
        Err(git_error(
            format!(
                "{}\nThe update is done, except for the files named above, which could not be written.{}",
                notices.join("\n"),
                left_out.iter().map(|line| format!("\n{line}")).collect::<String>()
            ),
            1,
        ))
    }
}

/// How deep a walk goes into submodules inside submodules (as deep as the patched libgit2 reads them).
const NESTED_AT_MOST: usize = 24;

/// The folders a walk is inside once it goes from the repository at `location` into `folder`; `above` are the ones
/// that repository is inside. None: the walk is in `folder` already, and does not enter it again.
fn going_into(above: &[PathBuf], location: &RepositoryLocation, folder: &Path) -> Result<Option<Vec<PathBuf>>> {
    let resolved = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut inside = above.to_vec();
    inside.extend(location.worktree_path.as_deref().map(resolved));
    if inside.contains(&resolved(folder)) {
        return Ok(None);
    }
    if inside.len() > NESTED_AT_MOST {
        return Err(unsupported(
            "update submodules",
            format!("submodules are nested more than {NESTED_AT_MOST} deep at {}", named(folder)),
        ));
    }
    Ok(Some(inside))
}

/// Where a submodule's superproject is going while the pre-walk looks at what is below it: nowhere (the index says what
/// is recorded), to a commit (its tree says), or to a commit that is not here yet (nothing says).
#[derive(Clone, Copy)]
enum Moving {
    No,
    To(Oid),
    Unknown,
}

/// An error that Git reports for one submodule and goes on past (`git submodule update` ends with exit code 1 after the
/// others were done), as opposed to a fatal one (128: a missing commit, a lock) that stops it.
fn keeps_going(error: &anyhow::Error) -> bool {
    crate::errors::unsupported(error).is_some()
        || error.downcast_ref::<crate::errors::GitError>().is_some_and(|git| git.exit_code == 1)
}

/// The errors of the submodules that failed, as one: the single one as it is, several as the lines of exit code 1.
fn failed(mut failures: Vec<anyhow::Error>) -> Result<()> {
    match failures.len() {
        0 => Ok(()),
        1 => Err(failures.remove(0)),
        _ => Err(git_error(failures.iter().map(|error| format!("{error:#}")).collect::<Vec<_>>().join("\n"), 1)),
    }
}

const LINKED: &str = "fatal: expected submodule path '";
const IN_CONFLICT: &str = "fatal: .gitmodules is in conflict";
const IN_CONFLICT_INSIDE: &str = "fatal: .gitmodules of the submodule '";

/// The repository's `.gitmodules` cannot be used. [`seen_from_above`] says in which submodule, where it is one.
fn in_conflict() -> anyhow::Error {
    let why = "so it does not say which address and settings its submodules have. Resolve it first, then try again.";
    git_error(format!("{IN_CONFLICT}, {why}"), 128)
}

/// The error of the look ahead inside the submodule `path`: a `.gitmodules` in conflict and a submodule behind a link are
/// named by the path from the repository above, since the person sees only the topmost one. Every other error goes on as
/// it is.
fn seen_from_above(error: anyhow::Error, path: &str) -> anyhow::Error {
    let Some(git) = error.downcast_ref::<crate::errors::GitError>() else { return error };
    let said = if let Some(rest) = git.message.strip_prefix(IN_CONFLICT_INSIDE) {
        format!("{IN_CONFLICT_INSIDE}{path}/{rest}")
    } else if let Some(rest) = git.message.strip_prefix(IN_CONFLICT) {
        format!("{IN_CONFLICT_INSIDE}{path}' is in conflict{rest}")
    } else if let Some(rest) = git.message.strip_prefix(LINKED) {
        format!("{LINKED}{path}/{rest}")
    } else {
        return error;
    };
    git_error(said, git.exit_code)
}

/// What an error of the submodules inside `path` says in the words of the repository above: every `submodule path 'x'`
/// is `path/x`, and a last line says that the update could not recurse into `path` (Git's `Failed to recurse into
/// submodule path`). A cancellation, a refusal of the engine and an error of a hook go on as they are.
fn recursing_from(error: anyhow::Error, path: &str) -> anyhow::Error {
    if crate::errors::unsupported(&error).is_some() || crate::cancel::is_cancelled(&error) {
        return error;
    }
    let Some(git) = error.downcast_ref::<crate::errors::GitError>() else { return error };
    let code = git.exit_code;
    if crate::native_write::hook_failed(&error).is_some() {
        let said = format!("fatal: Failed to recurse into submodule path '{path}'");
        return error.context(crate::errors::GitError { message: said, exit_code: code });
    }
    const MARK: &str = "submodule path '";
    let mut out = String::new();
    let mut rest = git.message.as_str();
    while let Some(at) = rest.find(MARK) {
        let (before, after) = rest.split_at(at + MARK.len());
        out.push_str(before);
        out.push_str(path);
        out.push('/');
        rest = after;
    }
    out.push_str(rest);
    out.push_str(&format!("\nfatal: Failed to recurse into submodule path '{path}'"));
    git_error(out, code)
}

/// The failed checkout of `commit` in the submodule at `path`, with the line `git submodule update` adds.
pub(crate) fn unable_to_check_out(error: anyhow::Error, commit: Oid, path: &str) -> anyhow::Error {
    // (the server of the large files asks who the person is, or whether they trust it)
    if crate::errors::unsupported(&error).is_some() || crate::lfs::bring::is_a_question(&error) {
        return error;
    }
    let said = format!("fatal: Unable to checkout '{commit}' in submodule path '{path}'");
    // Git's checkout dies (128) when a hook refuses the move of HEAD, and the update stops there; the error stays what it
    // was underneath, so a caller can still tell it is the hook
    if crate::native_write::hook_failed(&error).is_some() {
        return error.context(crate::errors::GitError { message: said, exit_code: 128 });
    }
    git_error(format!("{error:#}\n{said}"), 1)
}

/// A gitlink of the index.
struct Link {
    /// As shown: exact only when `raw_path` is UTF-8 (see `refuse_what_is_not_text`).
    path: String,
    raw_path: Vec<u8>,
    recorded: Oid,
}

fn fatal(error: &git2::Error) -> anyhow::Error {
    if let Some(refusal) = crate::errors::match_limit("do this", error) {
        return refusal;
    }
    git_error(format!("fatal: {}", error.message()), 128)
}

/// How a refusal names the repository of a submodule.
fn named(folder: &Path) -> String {
    format!("the repository of '{}'", folder.display())
}

/// The repository `submodule deinit` left in `.git/modules/<name>` is used again by an update, so one the engine cannot
/// read is refused with the populated ones, before the first write. Any other fault of it is `place_submodule`'s to say.
fn refuse_unread_left_behind(location: &RepositoryLocation, name: &str, folder: &Path) -> Result<()> {
    let Ok(gitdir) = crate::submodule_clone::checked_git_dir(&location.git_directory, name) else { return Ok(()) };
    if !gitdir.join("HEAD").is_file() {
        return Ok(());
    }
    crate::submodule_clone::refuse_used_by_another(&gitdir, folder)?;
    crate::write_guard::refuse_replaced(&gitdir, "update submodules", &named(&gitdir))?;
    match other_repository::open(&gitdir) {
        Err(error @ NotOpened::Format(_)) => Err(error.into_error("update submodules", &named(&gitdir))),
        _ => Ok(()),
    }
}

/// The commit that `tree` records for a submodule at exactly these bytes.
fn gitlink_in(repo: &Repository, tree: &git2::Tree<'_>, path: &[u8]) -> Option<Oid> {
    let mut at = tree.clone();
    let mut parts = path.split(|byte| *byte == b'/').peekable();
    while let Some(part) = parts.next() {
        let (id, mode) = at.get_name_bytes(part).map(|entry| (entry.id(), entry.filemode() as u32))?;
        if parts.peek().is_none() {
            return (mode == GITLINK).then_some(id);
        }
        at = repo.find_tree(id).ok()?;
    }
    None
}

impl Git {
    pub(crate) fn open_for_submodules(&self, location: &RepositoryLocation) -> Result<Repository> {
        self.config_context()
            .activate()
            .map_err(|reason| crate::errors::unsupported_error("update submodules", reason.reason().to_string()))?;
        // by the resolved folder: see `network_native::open_repository`
        other_repository::open(&crate::native_write::resolved_folder(location.command_directory()))
            .map_err(|error| error.into_error("update submodules", &named(location.command_directory())))
    }

    /// The location of the repository of a populated submodule. `Git::open` declines a repository with `core.worktree`
    /// (every submodule Git makes has one), so this reads it with libgit2 and accepts it only when its working folder
    /// is exactly `folder`: a `core.worktree` that points elsewhere (it is in a stranger's repository) is refused. So is a
    /// link that has come on the way since `folder` was made.
    pub(crate) fn open_submodule(&self, folder: &SubmoduleFolder) -> Result<RepositoryLocation> {
        folder.check()?;
        self.config_context()
            .activate()
            .map_err(|reason| crate::errors::unsupported_error("update submodules", reason.reason().to_string()))?;
        let repo = other_repository::open(&crate::native_write::resolved_folder(folder))
            .map_err(|error| error.into_error("update submodules", &named(folder)))?;
        // what is done in it moves its files and HEAD by the commits it has
        crate::write_guard::refuse_replaced(repo.commondir(), "update submodules", &named(folder))?;
        if !Self::works_in(&repo, folder) {
            let said = match repo.workdir() {
                Some(other) => format!(
                    "fatal: the submodule '{}' is set up for another folder, '{}'.\n\nThe setting core.worktree of its \
                     repository names that folder.",
                    folder.display(),
                    other.display()
                ),
                None => format!("fatal: the repository of the submodule '{}' has no working folder", folder.display()),
            };
            return Err(git_error(said, 128));
        }
        let trim = |path: &Path| match full_path(path).to_str() {
            Some(text) => Ok(PathBuf::from(text.trim_end_matches(['\\', '/']))),
            None => Err(unsupported("update submodules", format!("the path of {} is not UTF-8 text", named(folder)))),
        };
        Ok(RepositoryLocation {
            common_directory: trim(repo.commondir())?,
            git_directory: trim(repo.path())?,
            worktree_path: Some(trim(folder)?),
            is_bare: false,
        })
    }

    fn works_in(repo: &Repository, folder: &Path) -> bool {
        let real = |path: &Path| std::fs::canonicalize(path).ok();
        !repo.is_bare() && repo.workdir().and_then(real).is_some_and(|workdir| Some(workdir) == real(folder))
    }

    /// `update --init --recursive` or `update --recursive` for `paths` (all when empty), in the repository at `location`.
    pub(crate) fn native_update_submodules(
        &self,
        location: &RepositoryLocation,
        paths: &[String],
        init: bool,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        cancel.check()?;
        let call = Call::new(progress, cancel, init);
        self.refuse_what_needs_files(location, None, paths, &call, Moving::No, &[])?;
        self.update_in(location, None, paths, &call, &[])?;
        call.finished()
    }

    /// `update --remote -- <path>`: fetches in the submodule and checks out the tip of the branch `.gitmodules` names for it
    /// (the remote's HEAD without one), detached. Not recursive, as in Git.
    pub(crate) fn native_update_remote(
        &self,
        location: &RepositoryLocation,
        path: &str,
        progress: Option<&dyn Fn(Progress)>,
        cancel: &Cancel,
    ) -> Result<Vec<String>> {
        cancel.check()?;
        let call = Call::new(progress, cancel, false);
        let path = submodule_path(path)?;
        let repo = self.open_for_submodules(location)?;
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
        let in_use = InUse::of(&repo, &config);
        let modules = Self::modules_of(&repo, location)?;
        let (links, all) = Self::index_links(&repo)?;
        let worktree = location.worktree_path.clone().unwrap_or_default();
        let selected = Self::select(links, &all, std::slice::from_ref(&path))?;
        Self::refuse_unusable("check out the latest commit", &repo, &selected, &modules, &config, (false, false))?;
        let is_updated = |link: &Link| {
            let entry = modules.by_path(&link.raw_path);
            // (one that can't be told was refused above)
            let entry = entry.filter(|_| Self::is_active(&in_use, &modules, link).unwrap_or(false));
            entry.is_some_and(|entry| Self::strategy_of(&config, entry).ok() != Some(Some(Strategy::None)))
        };
        // (all of them before the first one is fetched)
        for link in selected.iter().filter(|link| is_updated(link)) {
            SubmoduleFolder::of(&worktree, &link.path)?;
        }
        for link in selected {
            let Some(entry) = modules.by_path(&link.raw_path) else { continue };
            let is_active = Self::is_active(&in_use, &modules, &link)?;
            call.note_unused(&link, is_active);
            if !is_active {
                continue;
            }
            let strategy = Self::strategy_of(&config, entry)?;
            if strategy == Some(Strategy::None) {
                continue;
            }
            if matches!(strategy, Some(Strategy::Rebase | Strategy::Merge)) {
                return Err(unsupported(
                    "check out the latest commit",
                    format!(
                        "the update setting of the submodule '{}' rebases or merges, which this engine does not do",
                        link.path
                    ),
                ));
            }
            let folder = SubmoduleFolder::of(&worktree, &link.path)?;
            if !Self::is_populated(&folder) {
                return Err(unsupported(
                    "check out the latest commit",
                    format!("the submodule '{}' is not checked out yet; initialize it first", link.path),
                ));
            }
            let nested = self.open_submodule(&folder)?;
            // `git fetch` in the submodule, then the tip of `<remote>/<branch>`
            self.fetch_into_submodule(&folder, call.progress, call.cancel)?;
            let nested_repo = self.open_for_submodules(&nested)?;
            let nested_config = nested_repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
            let remote = Self::default_remote_of(&nested_repo, &nested_config)
                .map_err(|unusable| unsupported("read the remote of a submodule", unusable.to_string()))?;
            let branch = match config.get_string(&format!("submodule.{}.branch", entry.name)).ok().or_else(|| entry.branch.clone()) {
                None => "HEAD".to_string(),
                Some(name) if name == "." => repo
                    .find_reference("HEAD")
                    .ok()
                    .and_then(|head| head.symbolic_target().ok().flatten().map(str::to_string))
                    .and_then(|target| target.strip_prefix("refs/heads/").map(str::to_string))
                    .ok_or_else(|| {
                        git_error(
                            "fatal: Unable to find current revision in submodule path: the superproject is not on a branch",
                            128,
                        )
                    })?,
                Some(name) => name,
            };
            let spec = format!("{remote}/{branch}");
            let tip = nested_repo
                .revparse_single(&spec)
                .and_then(|object| object.peel_to_commit())
                .map(|commit| commit.id())
                .map_err(|_| {
                    git_error(
                        format!("fatal: Unable to find current {spec} revision in submodule path '{}'", link.path),
                        1,
                    )
                })?;
            drop(nested_repo);
            self.bring_to(&nested, &folder, &link.path, tip, &call)?;
        }
        call.finished()
    }

    /// `sync --recursive -- <path>`.
    pub(crate) fn native_sync_submodule(&self, location: &RepositoryLocation, path: &str) -> Result<()> {
        let path = submodule_path(path)?;
        self.refuse_unread_before_sync(location, None, std::slice::from_ref(&path), &[])?;
        let mut done = Vec::new();
        self.sync_in(location, None, &[path], &[], "", &mut done).map_err(|error| {
            // (the first file could not be written: nothing was changed, and the error is Git's)
            if done.is_empty() {
                return error;
            }
            let why = crate::native_write::why(&error);
            let detail =
                format!("{why}. The new address is saved already in {}. A second try does the rest.", done.join(", "));
            crate::native_write::partial_error("update the address of a submodule", detail)
        })
    }

    // ---- reading ----------------------------------------------------------------------------------------------------

    /// The gitlinks of the index, merged entries left out, in index order.
    fn index_links(repo: &Repository) -> Result<(Vec<Link>, Vec<String>)> {
        let index = repo.index().map_err(|error| fatal(&error))?;
        let mut links = Vec::new();
        let mut all = Vec::new();
        for entry in index.iter() {
            let path = String::from_utf8_lossy(&entry.path).into_owned();
            let stage = (entry.flags >> 12) & 3;
            if entry.mode == GITLINK && stage == 0 {
                links.push(Link { path: path.clone(), raw_path: entry.path, recorded: entry.id });
            }
            all.push(path);
        }
        Ok((links, all))
    }

    /// Git's pathspec matching for plain paths: an entry is selected when it is the path or lies below it. A path
    /// that matches nothing in the index is Git's `pathspec ... did not match` (exit 1). Wildcards and pathspec
    /// magic are refused, since a submodule path is taken literally here.
    fn select(links: Vec<Link>, all: &[String], paths: &[String]) -> Result<Vec<Link>> {
        if paths.is_empty() {
            return Ok(links);
        }
        let mut wanted = Vec::new();
        for path in paths {
            let normal = path.replace('\\', "/");
            let normal = normal.trim_start_matches("./").trim_end_matches('/').to_string();
            if normal.starts_with(':') || normal.contains(['*', '?', '[']) {
                return Err(unsupported("update submodules", format!("the path '{path}' uses pattern matching")));
            }
            let matches =
                |entry: &str| entry == normal || entry.strip_prefix(&normal).is_some_and(|r| r.starts_with('/'));
            if !all.iter().any(|entry| matches(entry)) {
                return Err(git_error(format!("error: pathspec '{path}' did not match any file(s) known to git"), 1));
            }
            wanted.push(normal);
        }
        Ok(links
            .into_iter()
            .filter(|link| {
                wanted
                    .iter()
                    .any(|w| link.path == *w || link.path.strip_prefix(w.as_str()).is_some_and(|r| r.starts_with('/')))
            })
            .collect())
    }

    /// The engine makes folders and settings from text. A submodule whose path, name or address is not UTF-8 would get
    /// others than Git gives it, and a setting that cannot be read must not count as one that is not set (it would be
    /// replaced by the one of `.gitmodules`, and an update that runs a command would be a plain checkout). So it is
    /// refused by name when this call would touch it; one that is not in use is left alone, as Git leaves it, and is in
    /// nobody's way. `init`: the call takes the ones in use that are not yet. `sync`: the update setting does not matter.
    /// The error is the reason, for the caller to say what has been changed.
    fn unusable_for<'a>(
        repo: &Repository,
        links: impl IntoIterator<Item = &'a Link>,
        modules: &Modules,
        config: &Config,
        (init, sync): (bool, bool),
    ) -> std::result::Result<(), String> {
        let refused =
            |link: &Link, what: &str| Err(format!("the {what} of the submodule '{}' is not UTF-8 text", link.path));
        let said = |unusable: Unusable| unusable.to_string();
        let in_use = InUse::of(repo, config);
        for link in links {
            let odd_path = std::str::from_utf8(&link.raw_path).is_err();
            let Some(entry) = modules.by_path(&link.raw_path) else {
                if odd_path && init {
                    return refused(link, "path");
                }
                continue;
            };
            // (whether one with such a name is in use cannot be asked, so it counts as used)
            if entry.not_text == Some("name") {
                return refused(link, "name");
            }
            let key = |suffix: &str| format!("submodule.{}.{suffix}", entry.name);
            let is_active = in_use.holds(&entry.name, &link.raw_path).map_err(said)?;
            let address = config_value::setting(config, &key("url")).map_err(said)?;
            if !init && !is_active {
                continue;
            }
            if !sync {
                config_value::text(config, &key("update")).map_err(said)?;
                if matches!(Self::strategy_of(config, entry), Ok(Some(Strategy::None))) {
                    // it is not updated, but `init` still registers it: with the address of `.gitmodules` when it has none
                    if init && address.is_none() {
                        if let Some(what) = entry.not_text {
                            return refused(link, what);
                        }
                        if entry.url.as_deref().is_some_and(is_relative_url) {
                            Self::default_address(repo, config).map_err(said)?;
                        }
                    }
                    continue;
                }
            }
            if odd_path {
                return refused(link, "path");
            }
            if let Some(what) = entry.not_text {
                return refused(link, what);
            }
            address.map(|address| address.text().map(drop)).transpose().map_err(said)?;
            config_value::text(config, &key("branch")).map_err(said)?;
            if entry.url.as_deref().is_some_and(is_relative_url) {
                Self::default_address(repo, config).map_err(said)?;
            }
        }
        Ok(())
    }

    /// `unusable_for`, asked before the call has changed anything.
    fn refuse_unusable<'a>(
        operation: &str,
        repo: &Repository,
        links: impl IntoIterator<Item = &'a Link>,
        modules: &Modules,
        config: &Config,
        uses: (bool, bool),
    ) -> Result<()> {
        Self::unusable_for(repo, links, modules, config, uses)
            .map_err(|why| unsupported(operation, format!("{why}; nothing was changed")))
    }

    /// The key of the default remote's address, and the address: what cannot be read is not "none", since what is
    /// resolved against it would be another address.
    fn default_address(repo: &Repository, config: &Config) -> config_value::Read<(String, Option<String>)> {
        let key = format!("remote.{}.url", Self::default_remote_of(repo, config)?);
        let address = config_value::text(config, &key)?;
        Ok((key, address))
    }

    /// What declares the submodules of `location` for a write: `.gitmodules` on the disk, or when it is not there the one in
    /// the index, or in the last commit when its deletion is staged, as with Git. While it is in conflict the file on the
    /// disk may hold the address of one side, so nothing is taken from it (Git ends with success then, and has done
    /// nothing; a known difference).
    pub(crate) fn modules_of(repo: &Repository, location: &RepositoryLocation) -> Result<Modules> {
        let Some(worktree) = &location.worktree_path else { return Ok(Modules::default()) };
        let file = worktree.join(".gitmodules");
        let recorded = recorded_gitmodules(repo).map_err(|error| fatal(&error))?;
        if matches!(recorded, Recorded::InConflict) {
            return Err(in_conflict());
        }
        match (file.symlink_metadata(), recorded) {
            (Err(error), Recorded::Index(id) | Recorded::Commit(id)) if crate::not_there::is_absent(&error) => {
                Modules::read_text(repo.find_blob(id).map_err(|error| fatal(&error))?.content())
            }
            _ => Modules::read(&file),
        }
    }

    /// Whether the submodule at `link` is in use. One that `.gitmodules` does not know is not.
    fn is_active(in_use: &InUse<'_>, modules: &Modules, link: &Link) -> Result<bool> {
        let Some(entry) = modules.by_path(&link.raw_path) else { return Ok(false) };
        in_use.holds(&entry.name, &link.raw_path).unsupported("update submodules")
    }

    /// [`Git::select`] for an update: without a path, `--init` takes all submodules, but where `submodule.active` is set
    /// only the ones in use.
    fn select_for(
        call: &Call<'_>,
        (links, all): (Vec<Link>, &[String]),
        paths: &[String],
        in_use: &InUse<'_>,
        modules: &Modules,
    ) -> Result<Vec<Link>> {
        let selected = Self::select(links, all, paths)?;
        if !(call.init && paths.is_empty() && in_use.has_patterns) {
            return Ok(selected);
        }
        let used = |link: Link| match Self::is_active(in_use, modules, &link) {
            Ok(is_used) => is_used.then_some(Ok(link)),
            Err(error) => Some(Err(error)),
        };
        selected.into_iter().filter_map(used).collect()
    }

    /// `branch.<HEAD>.remote` of the repository, else `origin`.
    fn default_remote_of(repo: &Repository, config: &Config) -> config_value::Read<String> {
        let Ok(head) = repo.find_reference("HEAD") else { return Ok("origin".to_string()) };
        let Some(branch) = head.symbolic_target_bytes().and_then(|target| target.strip_prefix(b"refs/heads/")) else {
            return Ok("origin".to_string());
        };
        let Ok(branch) = std::str::from_utf8(branch) else {
            return Err(Unusable { setting: "HEAD".to_string(), why: config_value::Why::NotText });
        };
        let remote = config_value::text(config, &format!("branch.{branch}.remote"))?;
        Ok(remote.filter(|remote| !remote.is_empty()).unwrap_or_else(|| "origin".to_string()))
    }

    /// A relative address resolved as Git does it: against the address of the default remote, or, without one, against
    /// this folder (and Git says so).
    pub(crate) fn resolve_relative(
        location: &RepositoryLocation,
        repo: &Repository,
        config: &Config,
        url: &str,
        up: Option<&str>,
        notes: &mut Vec<String>,
    ) -> Result<String> {
        let (key, address) = Self::default_address(repo, config)
            .map_err(|unusable| unsupported("update submodules", unusable.to_string()))?;
        let base = match address {
            Some(value) => value,
            None => {
                notes.push(format!(
                    "warning: could not look up configuration '{key}'. Assuming this repository is its own \
                     authoritative upstream."
                ));
                location
                    .worktree_path
                    .as_ref()
                    .map(|path| crate::paths::full_path(path).to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default()
            }
        };
        crate::address_above::resolved(&base, url, up)
    }

    fn strategy_of(config: &Config, entry: &Entry) -> Result<Option<Strategy>> {
        let key = format!("submodule.{}.update", entry.name);
        let configured = config.get_string(&key).ok();
        let text = configured.as_deref().or(entry.update.as_deref());
        let Some(text) = text else { return Ok(None) };
        match Strategy::parse(text) {
            Some(Strategy::Command) => Err(unsupported(
                "update submodules",
                format!("{key} runs a command ({text}), which this engine does not start"),
            )),
            Some(strategy) => Ok(Some(strategy)),
            None => Err(git_error(format!("fatal: invalid value for '{key}'"), 128)),
        }
    }

    /// The folder of `link` in the repository at `location`, which is the checkout in `around` when it is a submodule itself.
    fn folder_of(
        location: &RepositoryLocation,
        around: Option<&SubmoduleFolder>,
        link: &Link,
    ) -> Result<SubmoduleFolder> {
        match around {
            Some(around) => around.inside(&link.path),
            None => SubmoduleFolder::of(location.worktree_path.as_deref().unwrap_or(Path::new("")), &link.path),
        }
    }

    fn is_populated(folder: &SubmoduleFolder) -> bool {
        folder.join(".git").symlink_metadata().is_ok()
    }

    fn head_of(folder: &SubmoduleFolder) -> Result<Option<Oid>> {
        let repo =
            other_repository::open(folder).map_err(|error| error.into_error("update submodules", &named(folder)))?;
        Ok(repo.head().ok().and_then(|head| head.target()))
    }

    // ---- the refusals that come before the first write --------------------------------------------------------------

    /// Walks what the call will touch without writing: a populated submodule at another commit than the recorded one
    /// needs files of its folder changed, and a strategy the engine does not do needs a command. `moving` says whether
    /// the repository at `location` is itself going to another commit by this call: then the commits its submodules are
    /// recorded at are those of the tree it is going to, which the index does not tell yet.
    fn refuse_what_needs_files(
        &self,
        location: &RepositoryLocation,
        around: Option<&SubmoduleFolder>,
        paths: &[String],
        call: &Call<'_>,
        moving: Moving,
        above: &[PathBuf],
    ) -> Result<()> {
        let repo = self.open_for_submodules(location)?;
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
        let in_use = InUse::of(&repo, &config);
        let (links, all) = Self::index_links(&repo)?;
        let target_tree = match moving {
            Moving::To(commit) => repo.find_commit(commit).and_then(|commit| commit.tree()).ok(),
            _ => None,
        };
        // a conflict is in the index that is there now, also when the repository is going to another commit
        if target_tree.is_some()
            && matches!(recorded_gitmodules(&repo).map_err(|error| fatal(&error))?, Recorded::InConflict)
        {
            return Err(in_conflict());
        }
        // what the update will read is the `.gitmodules` of the commit this repository is at when it gets to them: for a
        // repository that is going to another commit, that commit's (its update settings can differ from the ones here)
        let modules = match &target_tree {
            Some(tree) => match tree.get_path(Path::new(".gitmodules")) {
                Ok(found) => match repo.find_blob(found.id()) {
                    Ok(blob) => Modules::read_text(blob.content())?,
                    Err(_) => Self::modules_of(&repo, location)?,
                },
                Err(_) => Modules::default(),
            },
            None => Self::modules_of(&repo, location)?,
        };
        let selected = Self::select_for(call, (links, &all), paths, &in_use, &modules)?;
        // (in the commit it is going to, the submodules are the ones that commit has)
        let of_target: Option<Vec<Link>> = target_tree.as_ref().map(|tree| {
            let paths = modules.entries.iter().filter_map(|entry| entry.path.as_ref());
            paths
                .filter_map(|path| {
                    let recorded = gitlink_in(&repo, tree, path)?;
                    Some(Link { path: String::from_utf8_lossy(path).into_owned(), raw_path: path.clone(), recorded })
                })
                .collect()
        });
        Self::refuse_unusable(
            "update submodules",
            &repo,
            of_target.as_ref().unwrap_or(&selected),
            &modules,
            &config,
            (call.init, false),
        )?;
        for link in selected {
            let Some(entry) = modules.by_path(&link.raw_path) else { continue };
            if !call.init && !Self::is_active(&in_use, &modules, &link)? {
                continue;
            }
            let strategy = Self::strategy_of(&config, entry)?;
            if strategy == Some(Strategy::None) {
                continue;
            }
            let folder = Self::folder_of(location, around, &link)?;
            if !Self::is_populated(&folder) {
                refuse_unread_left_behind(location, &entry.name, &folder)?;
                continue;
            }
            // the commit this submodule is recorded at when the update gets to it (None: not known)
            let recorded = match (moving, &target_tree) {
                (Moving::No, _) => Some(link.recorded),
                (Moving::To(_), Some(tree)) => match tree.get_path(Path::new(&link.path)) {
                    Ok(found) if found.filemode() as u32 == GITLINK => Some(found.id()),
                    // not a submodule any more in the tree it moves to: the update leaves it alone
                    _ => continue,
                },
                _ => None,
            };
            let head = Self::head_of(&folder)?;
            // populated: at another commit it is checked out there, which is `git checkout`; the other strategies would
            // rebase or merge, which this engine does not do
            if matches!(strategy, Some(Strategy::Rebase | Strategy::Merge)) {
                if recorded.is_none() {
                    return Err(unsupported(
                        "update submodules",
                        format!(
                            "the submodule '{}' has an update setting that rebases or merges, and the commit that its \
                             repository moves to is not fetched yet, so it cannot be told whether the submodule is at \
                             the recorded commit (it is left alone there, and rebased or merged elsewhere, which this \
                             engine does not do). Fetch first, then update; nothing was changed",
                            link.path
                        ),
                    ));
                }
                if recorded.is_some_and(|at| head != Some(at)) {
                    return Err(unsupported(
                        "update submodules",
                        format!(
                            "the submodule '{}' is not at the recorded commit and its update setting rebases or merges, \
                             which this engine does not do",
                            link.path
                        ),
                    ));
                }
            }
            let Some(inside) = going_into(above, location, &folder)? else { continue };
            let nested = self.open_submodule(&folder)?;
            let nested_moving = match recorded {
                Some(at) if head == Some(at) => Moving::No,
                Some(at) => Moving::To(at),
                None => Moving::Unknown,
            };
            self.refuse_what_needs_files(&nested, Some(&folder), &[], call, nested_moving, &inside)
                .map_err(|error| seen_from_above(error, &link.path))?;
        }
        Ok(())
    }

    // ---- update ---------------------------------------------------------------------------------------------------

    /// Git goes on to the next submodule when one is refused (a changed file in the way, a setting this engine does not
    /// follow) and ends with exit code 1; only a fatal error (128) stops it.
    fn update_in(
        &self,
        location: &RepositoryLocation,
        around: Option<&SubmoduleFolder>,
        paths: &[String],
        call: &Call<'_>,
        above: &[PathBuf],
    ) -> Result<()> {
        let repo = self.open_for_submodules(location)?;
        let modules = Self::modules_of(&repo, location)?;
        let (links, all) = Self::index_links(&repo)?;
        // (again: a repository that was cloned or moved by this call shows its submodules only now)
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
        let in_use = InUse::of(&repo, &config);
        let selected = Self::select_for(call, (links, &all), paths, &in_use, &modules)?;
        if selected.is_empty() {
            return Ok(());
        }
        {
            let uses = (call.init, false);
            Self::unusable_for(&repo, &selected, &modules, &config, uses)
                .map_err(|why| unsupported("update submodules", why))?;
            // (before the first setting is written)
            for link in &selected {
                let entry = modules.by_path(&link.raw_path);
                let is_touched = call.init || Self::is_active(&in_use, &modules, link)?;
                let Some(entry) = entry.filter(|_| is_touched) else { continue };
                if Self::strategy_of(&config, entry).ok() != Some(Some(Strategy::None)) {
                    Self::folder_of(location, around, link)?;
                }
            }
        }
        // 1. register (`update --init`): every selected path, in order, before any clone
        if call.init {
            for link in &selected {
                self.init_one(location, &repo, &modules, link)?;
            }
        }
        if !call.init && !paths.is_empty() {
            for link in &selected {
                call.note_unused(link, Self::is_active(&in_use, &modules, link)?);
            }
        }
        // 2. update each one
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
        let mut failures = Vec::new();
        for link in &selected {
            call.cancel.check()?;
            match self.update_one((location, around), &repo, &modules, &config, link, call, above) {
                Ok(()) => {}
                Err(error) if keeps_going(&error) => failures.push(error),
                Err(error) => return Err(error),
            }
        }
        failed(failures)
    }

    /// The update of one submodule, and of the ones inside it.
    #[allow(clippy::too_many_arguments)]
    fn update_one(
        &self,
        (location, around): (&RepositoryLocation, Option<&SubmoduleFolder>),
        repo: &Repository,
        modules: &Modules,
        config: &Config,
        link: &Link,
        call: &Call<'_>,
        above: &[PathBuf],
    ) -> Result<()> {
        let Some(entry) = modules.by_path(&link.raw_path) else { return Ok(()) };
        if !Self::is_active(&InUse::of(repo, config), modules, link)? {
            return Ok(());
        }
        let Some(url) = config.get_string(&format!("submodule.{}.url", entry.name)).ok().or_else(|| entry.url.clone())
        else {
            return Ok(());
        };
        let strategy = Self::strategy_of(config, entry)?;
        if strategy == Some(Strategy::None) {
            return Ok(());
        }
        let folder = Self::folder_of(location, around, link)?;
        self.resume_initialize(location, &entry.name, link, &folder)?;
        let Some(inside) = going_into(above, location, &folder)? else { return Ok(()) };
        let nested_location = if Self::is_populated(&folder) {
            let nested = self.open_submodule(&folder)?;
            // decided here, after the superproject moved: the commit it recorded is the one of the tree it is at now
            if matches!(strategy, Some(Strategy::Rebase | Strategy::Merge)) {
                let nested_repo = self.open_for_submodules(&nested)?;
                let at = nested_repo.head().ok().and_then(|head| head.target());
                if at != Some(link.recorded) {
                    return Err(unsupported(
                        "update submodules",
                        format!(
                            "the submodule '{}' is not at the recorded commit and its update setting rebases or merges, \
                             which this engine does not do. Its repository was not changed",
                            link.path
                        ),
                    ));
                }
            }
            self.bring_to(&nested, &folder, &link.path, link.recorded, call)?;
            nested
        } else {
            let mut notes = Vec::new();
            let address = if is_relative_url(&url) {
                Self::resolve_relative(location, repo, config, &url, None, &mut notes)?
            } else {
                url.clone()
            };
            let place = Place {
                name: &entry.name,
                path: &link.path,
                folder: folder.clone(),
                url: &address,
                recorded: Some(link.recorded),
                branch: None,
                config,
            };
            let mut created = Created::default();
            match self.place_submodule(location, &place, call.progress, call.cancel, None, &mut created) {
                Ok(()) => {
                    call.note(std::mem::take(&mut created.notices));
                    call.left_out.borrow_mut().append(&mut created.left_out);
                    self.open_submodule(&folder)?
                }
                Err(error) => return Err(created.undo_after(error)),
            }
        };
        self.update_in(&nested_location, Some(&folder), &[], call, &inside)
            .map_err(|error| recursing_from(error, &link.path))
    }

    /// Clears the way after a process that was killed while it initialized this submodule. When it had written no file yet, the
    /// folder is made new; when all of them are there, or the checkout that follows writes them, nothing is to do. Otherwise
    /// the folder is named: Git ends with success there, and the missing files show as deleted.
    fn resume_initialize(
        &self,
        location: &RepositoryLocation,
        name: &str,
        link: &Link,
        folder: &SubmoduleFolder,
    ) -> Result<()> {
        use crate::submodule_unfinished as unfinished;
        let gitdir = crate::submodule_clone::checked_git_dir(&location.git_directory, name)?;
        if !unfinished::is_half_initialized(&gitdir) {
            return Ok(());
        }
        let (whole_folder, whole_gitdir) = (full_path(folder), full_path(&gitdir));
        let pointer = crate::submodule_clone::pointer_to(&whole_gitdir, &whole_folder);
        folder.check()?;
        if Self::is_populated(folder) {
            unfinished::clear_pointer(&whole_folder, &pointer, true);
        }
        if !Self::is_populated(folder) {
            unfinished::clear_locks(&gitdir, folder);
            return Ok(());
        }
        let whole = other_repository::open(folder).is_ok_and(|repo| unfinished::has_every_file(&repo));
        if Self::head_of(folder)? == Some(link.recorded) && !whole {
            return Err(git_error(
                format!(
                    "error: Initializing the submodule '{0}' was interrupted while its files were written. Take what you want to \
keep out of the folder '{0}', remove the folder, and initialize the submodule again: what was downloaded is used.",
                    link.path
                ),
                1,
            ));
        }
        unfinished::unmark_initializing(&gitdir);
        Ok(())
    }

    /// `git checkout -q <commit>` in the populated submodule, after a fetch when it does not have the commit. Nothing
    /// is done when HEAD is there already.
    fn bring_to(
        &self,
        nested: &RepositoryLocation,
        folder: &SubmoduleFolder,
        path: &str,
        commit: Oid,
        call: &Call<'_>,
    ) -> Result<()> {
        let repo = self.open_for_submodules(nested)?;
        let at = repo.head().ok().and_then(|head| head.target());
        if at == Some(commit) {
            return Ok(());
        }
        let has_it = repo.find_commit(commit).is_ok();
        // (before the fetch: what the checkout would refuse after it is refused with nothing fetched)
        HookSet::locate(self, &repo, "update submodules")
            .and_then(|mut hooks| hooks.ensure_runnable("update submodules", &crate::submodule_checkout::HOOKS))
            .map_err(|error| unable_to_check_out(error, commit, path))?;
        drop(repo);
        if !has_it {
            self.fetch_into_submodule(folder, call.progress, call.cancel)?;
            let repo = self.open_for_submodules(nested)?;
            if repo.find_commit(commit).is_err() {
                return Err(crate::submodule_clone::missing_commit(path, commit));
            }
        }
        crate::lfs::bring::rounds(self, nested, call.progress, call.cancel, |round| {
            // (a fetch and the large files can have taken long)
            folder.check()?;
            crate::submodule_checkout::check_out_detached(self, nested, commit, None, call.cancel, round)
        })
        .map(|notices| call.note(notices))
        .map_err(|error| unable_to_check_out(error, commit, path))
    }

    /// `git submodule init` for one path.
    fn init_one(&self, location: &RepositoryLocation, repo: &Repository, modules: &Modules, link: &Link) -> Result<()> {
        let missing = |modules: &Modules| {
            git_error(
                modules
                    .with_warnings(&format!("fatal: No url found for submodule path '{}' in .gitmodules", link.path)),
                128,
            )
        };
        let Some(entry) = modules.by_path(&link.raw_path) else { return Err(missing(modules)) };
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
        let is_active = Self::is_active(&InUse::of(repo, &config), modules, link)?;
        let key = |suffix: &str| format!("submodule.{}.{suffix}", entry.name);
        let write =
            |name: &str, value: &str| set_config(self, Some(location), ConfigScope::Local, &key(name), Some(value));
        // one that is there stays as it is, whatever it says: only what is not set is taken from `.gitmodules`
        let is_set = |name: &str| {
            config_value::setting(&config, &key(name))
                .map(|found| found.is_some())
                .map_err(|unusable| unsupported("update submodules", unusable.to_string()))
        };
        // (both are asked before the first write)
        let (has_url, has_update) = (is_set("url")?, is_set("update")?);
        if !is_active {
            write("active", "true")?;
        }
        if !has_url {
            let Some(declared) = &entry.url else { return Err(missing(modules)) };
            let url = if is_relative_url(declared) {
                Self::resolve_relative(location, repo, &config, declared, None, &mut Vec::new())?
            } else {
                declared.clone()
            };
            write("url", &url)?;
        }
        if !has_update && let Some(update) = &entry.update {
            write("update", update)?;
        }
        Ok(())
    }

    // ---- sync -----------------------------------------------------------------------------------------------------

    /// The submodules a sync reaches, looked at before it writes the first address: it goes from the superproject inwards
    /// and would otherwise stop at a repository the engine cannot read after it changed the one above.
    fn refuse_unread_before_sync(
        &self,
        location: &RepositoryLocation,
        around: Option<&SubmoduleFolder>,
        paths: &[String],
        above: &[PathBuf],
    ) -> Result<()> {
        let repo = self.open_for_submodules(location)?;
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
        let modules = Self::modules_of(&repo, location)?;
        let (links, all) = Self::index_links(&repo)?;
        let selected = Self::select(links, &all, paths)?;
        Self::refuse_unusable("sync submodules", &repo, &selected, &modules, &config, (false, true))?;
        let in_use = InUse::of(&repo, &config);
        for link in selected {
            let has_address = modules.by_path(&link.raw_path).is_some_and(|entry| entry.url.is_some());
            if !has_address || !Self::is_active(&in_use, &modules, &link)? {
                continue;
            }
            let folder = Self::folder_of(location, around, &link)?;
            if !Self::is_populated(&folder) {
                continue;
            }
            let Some(inside) = going_into(above, location, &folder)? else { continue };
            match self.open_submodule(&folder) {
                Ok(nested) => {
                    let nested_repo = self.open_for_submodules(&nested)?;
                    let config = nested_repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
                    Self::default_remote_of(&nested_repo, &config).unsupported("sync submodules")?;
                    self.refuse_unread_before_sync(&nested, Some(&folder), &[], &inside)
                        .map_err(|error| seen_from_above(error, &link.path))?
                }
                Err(error)
                    if crate::errors::unsupported(&error).is_some()
                        || other_repository::open(&folder).is_ok_and(|repo| !Self::works_in(&repo, &folder)) =>
                {
                    return Err(error);
                }
                // any other fault is the sync's own to report, when it gets there
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// `place` is the path from the topmost repository to this one (`libs/lib/`), and `done` gets a name for each file that
    /// was written.
    fn sync_in(
        &self,
        location: &RepositoryLocation,
        around: Option<&SubmoduleFolder>,
        paths: &[String],
        above: &[PathBuf],
        place: &str,
        done: &mut Vec<String>,
    ) -> Result<()> {
        let repo = self.open_for_submodules(location)?;
        let config = repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
        let in_use = InUse::of(&repo, &config);
        let modules = Self::modules_of(&repo, location)?;
        let (links, all) = Self::index_links(&repo)?;
        for link in Self::select(links, &all, paths)? {
            let Some(entry) = modules.by_path(&link.raw_path) else { continue };
            let Some(declared) = &entry.url else { continue };
            if !Self::is_active(&in_use, &modules, &link)? {
                continue;
            }
            let (origin, super_url) = if is_relative_url(declared) {
                let up = up_path(&link.path);
                (
                    Self::resolve_relative(location, &repo, &config, declared, Some(&up), &mut Vec::new())?,
                    Self::resolve_relative(location, &repo, &config, declared, None, &mut Vec::new())?,
                )
            } else {
                (declared.clone(), declared.clone())
            };
            let folder = Self::folder_of(location, around, &link)?;
            set_config(
                self,
                Some(location),
                ConfigScope::Local,
                &format!("submodule.{}.url", entry.name),
                Some(&super_url),
            )?;
            let shown = format!("{place}{}", link.path);
            done.push(match place.strip_suffix('/') {
                None => format!("the settings of this repository (for '{shown}')"),
                Some(folder) => format!("the settings of '{folder}' (for '{shown}')"),
            });
            if !Self::is_populated(&folder) {
                continue;
            }
            let Some(inside) = going_into(above, location, &folder)? else { continue };
            let nested = self.open_submodule(&folder)?;
            let nested_repo = self.open_for_submodules(&nested)?;
            let nested_config = nested_repo.config().and_then(|mut c| c.snapshot()).map_err(|error| fatal(&error))?;
            let remote = Self::default_remote_of(&nested_repo, &nested_config)
                .map_err(|unusable| unsupported("read the remote of a submodule", unusable.to_string()))?;
            folder.check()?;
            set_config(self, Some(&nested), ConfigScope::Local, &format!("remote.{remote}.url"), Some(&origin))?;
            drop(nested_repo);
            done.push(format!("'{shown}' itself"));
            let place = format!("{shown}/");
            self.sync_in(&nested, Some(&folder), &[], &inside, &place, done)
                .map_err(|error| seen_from_above(error, &link.path))?;
        }
        Ok(())
    }
}
