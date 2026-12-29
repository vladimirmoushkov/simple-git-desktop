//! What libgit2 cannot do exactly like Git is refused before the first file or ref is touched, naming the setting or
//! situation. Each refusal is an [`Unsupported`](crate::Unsupported) error, except the ones Git itself raises (a branch
//! in use elsewhere, a conflict), which carry Git's own words and exit code.

use super::checkout_guards::Change;
use crate::Git;
use crate::attribute_lines::AttributeLines;
use crate::native::SMALL_WORKING_FILE_LIMIT;
use crate::native_patch::attributes::{Attributes, IndexBlob, IndexBlobs, IndexFallback, ReadOrder, Setting, Sources};
use crate::native_patch::convert;
use crate::process::{Decline, git_error, unsupported_error};
use crate::ref_store::own_names::OneBranch;
use crate::{config_value, filter_commands};
use anyhow::Result;
use git2::{Config, ErrorCode, Index, ObjectType, Oid, Repository, RepositoryState};
use std::cell::LazyCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// `commit.gpgSign` that cannot be read as a boolean (Git stops for it) is refused, so that an operation never produces
/// an unsigned commit that was to be signed. Then [`unsupported_text_setting`].
pub fn unsupported_commit_setting(config: &Config) -> Option<(String, String)> {
    match config.get_bool("commit.gpgsign") {
        Ok(_) => {}
        Err(error) if error.code() == ErrorCode::NotFound => {}
        Err(error) => {
            return Some((
                "commit.gpgSign".into(),
                format!(
                    "commit.gpgSign cannot be read as a yes or no value ({}); Git stops the commit for that, and so does \
                     this engine (it would otherwise make an unsigned commit)",
                    error.message()
                ),
            ));
        }
    }
    unsupported_text_setting(config)
}

/// The first setting that makes a commit's text differ from Git's, with the reason, or None. Owner decision 6: a commit
/// encoding other than UTF-8 and (with `commit.cleanup=strip`, the only mode in which the comment character matters for a
/// message given on the command line) a comment character that is `auto`.
pub(super) fn unsupported_text_setting(config: &Config) -> Option<(String, String)> {
    unsupported_text_setting_of(config, false)
}

fn unsupported_text_setting_of(config: &Config, strips: bool) -> Option<(String, String)> {
    let encoding = config.get_entry("i18n.commitencoding").ok().filter(|entry| entry.has_value());
    if let Some(encoding) = encoding.map(|entry| String::from_utf8_lossy(entry.value_bytes()).into_owned())
        && !encoding.eq_ignore_ascii_case("utf-8")
        && !encoding.eq_ignore_ascii_case("utf8")
    {
        return Some((
            "i18n.commitEncoding".into(),
            format!("i18n.commitEncoding is {encoding}, and only UTF-8 commits can be made here"),
        ));
    }
    let cleanup = if strips { Some("strip".to_string()) } else { config.get_string("commit.cleanup").ok() };
    if cleanup.as_deref() == Some("strip")
        && let Ok(Some(setting)) = comment_setting(config)
        && comment_text(config).is_none()
    {
        let value = setting.text().map_or_else(|_| "not UTF-8 text".to_string(), |value| format!("{value:?}"));
        return Some((
            setting.name.clone(),
            format!(
                "{} is {value}, which cannot tell the comments of a commit message ({})",
                setting.name,
                if strips { "a kept message loses them" } else { "commit.cleanup is strip" }
            ),
        ));
    }
    None
}

/// The comment character when it is one ASCII character.
pub(crate) fn comment_char_of(setting: &str) -> Option<u8> {
    match setting.as_bytes() {
        [byte] if byte.is_ascii() && !byte.is_ascii_whitespace() => Some(*byte),
        _ => None,
    }
}

/// `core.commentString` or `core.commentChar`: the two names are one setting, and the one Git reads last wins,
/// whatever file it is in.
pub(crate) fn comment_setting(config: &Config) -> config_value::Read<Option<config_value::Setting>> {
    Ok(config_value::any_of(config, &["core.commentString", "core.commentChar"])?.pop())
}

/// The comment character of `config` (`#` unless set); `None` when the setting cannot be reproduced.
pub(crate) fn comment_char(config: &Config) -> Option<u8> {
    match comment_setting(config) {
        Ok(Some(setting)) => setting.text().ok().and_then(comment_char_of),
        Ok(None) => Some(b'#'),
        Err(_) => None,
    }
}

/// The text a comment line of `config` begins with (`#` unless set), of any length. `None` for `auto`, which Git chooses by
/// the message, and for what Git refuses (nothing, or a line end in it).
pub(crate) fn comment_text(config: &Config) -> Option<String> {
    match comment_setting(config) {
        Ok(Some(setting)) => setting
            .text()
            .ok()
            .filter(|text| !text.is_empty() && !text.contains('\n') && !text.eq_ignore_ascii_case("auto"))
            .map(str::to_string),
        Ok(None) => Some("#".to_string()),
        Err(_) => None,
    }
}

/// A setting that is present without a value (`[core]` then `commentChar` on a line of its own) is a Git error for a
/// string variable, while libgit2 hands the value over as an empty string. The engine refuses by name when one of the
/// settings it reads is in that state, and doesn't call `remove_multivar` and `set_multivar`.
pub fn refuse_valueless(config: &Config, operation: &str, keys: &[&str]) -> Result<()> {
    let Ok(mut entries) = config.entries(None) else { return Ok(()) };
    while let Some(Ok(entry)) = entries.next() {
        if entry.has_value() {
            continue;
        }
        let Ok(name) = entry.name() else { continue };
        if keys.iter().any(|key| key.eq_ignore_ascii_case(name)) {
            return Err(unsupported_error(
                operation.to_string(),
                format!(
                    "the setting {name} has no value, which stops Git too; nothing was changed. Give it a value and try again"
                ),
            ));
        }
    }
    Ok(())
}

/// The settings a commit reads as strings.
pub const COMMIT_STRING_SETTINGS: [&str; 6] =
    ["commit.cleanup", "core.commentchar", "core.commentstring", "i18n.commitencoding", "user.name", "user.email"];

/// Signing is not asked here: `signing::Signer` answers for it. `strips`: the message loses its comments whatever
/// `commit.cleanup` says.
pub fn refuse_commit_settings(repo: &Repository, operation: &str, strips: bool) -> Result<()> {
    let config = crate::config_value::as_they_are(repo)?;
    refuse_valueless(&config, operation, &COMMIT_STRING_SETTINGS)?;
    match unsupported_text_setting_of(&config, strips) {
        Some((_, reason)) => Err(unsupported_error(operation.to_string(), reason)),
        None => Ok(()),
    }
}

/// A commit is only made in a clean state or in the middle of a merge, a bisect or a single cherry-pick (the commit
/// then takes the picked commit's author and the message Git kept). A rebase, a cherry-pick of several commits, a
/// revert or a mailbox apply has its own rules, which are not reproduced here.
pub fn refuse_state_for_commit(repo: &Repository) -> Result<()> {
    let what = match repo.state() {
        // a pick of several commits that stopped on one (libgit2 says so only while CHERRY_PICK_HEAD exists): the pick
        // being committed is the one CHERRY_PICK_HEAD names, and the commit ends the sequence when it was the last
        RepositoryState::Clean
        | RepositoryState::Merge
        | RepositoryState::Bisect
        | RepositoryState::CherryPick
        | RepositoryState::CherryPickSequence => {
            return Ok(());
        }
        RepositoryState::Revert | RepositoryState::RevertSequence => "a revert is in progress",
        RepositoryState::Rebase | RepositoryState::RebaseInteractive | RepositoryState::RebaseMerge => {
            "a rebase is in progress"
        }
        RepositoryState::ApplyMailbox | RepositoryState::ApplyMailboxOrRebase => "a mailbox apply is in progress",
    };
    Err(unsupported_error("commit", format!("{what}; finish or abort it first")))
}

/// Git refuses to switch branches (or to create one with `switch -c`) while a merge, rebase, cherry-pick, revert or
/// mailbox apply is in progress. A bisect does not stop it.
pub fn refuse_state_for_switch(repo: &Repository) -> Result<()> {
    let (doing, quit) = match repo.state() {
        // libgit2 says Clean when only `sequencer/` is left (a cherry-pick or revert of several commits whose current
        // step was committed): Git reads the first step of `sequencer/todo` and refuses by what that is
        RepositoryState::Clean => match sequencer_action(repo) {
            Some(Sequenced::Pick) => ("cherry-picking", "git cherry-pick --quit"),
            Some(Sequenced::Revert) => ("reverting", "git revert --quit"),
            None => return Ok(()),
        },
        RepositoryState::Bisect => return Ok(()),
        RepositoryState::Merge => ("merging", "git merge --quit"),
        RepositoryState::Revert | RepositoryState::RevertSequence => ("reverting", "git revert --quit"),
        RepositoryState::CherryPick | RepositoryState::CherryPickSequence => {
            ("cherry-picking", "git cherry-pick --quit")
        }
        RepositoryState::Rebase | RepositoryState::RebaseInteractive | RepositoryState::RebaseMerge => {
            ("rebasing", "git rebase --quit")
        }
        RepositoryState::ApplyMailbox | RepositoryState::ApplyMailboxOrRebase => ("applying a patch", "git am --quit"),
    };
    Err(git_error(
        format!("fatal: cannot switch branch while {doing}\nConsider \"{quit}\" or \"git worktree add\"."),
        128,
    ))
}

/// What the sequencer folder is doing.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Sequenced {
    Pick,
    Revert,
}

/// The kind of the steps left in `sequencer/todo`, read as Git reads it (measured with Git 2.46): leading white space
/// (blank lines too) is skipped, and the first word decides, if a space or a tab follows it: `pick` or `p` is a
/// cherry-pick, `revert` a revert. Nothing else counts: a comment line first, `r` (reword), a word followed by the end
/// of the line, a word with something more on it (`pickx`). `None` when there is no todo file or it names no such step.
pub fn sequencer_action(repo: &Repository) -> Option<Sequenced> {
    let todo = std::fs::read(repo.path().join("sequencer").join("todo")).ok()?;
    let is_space = |b: &u8| matches!(*b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
    let rest = &todo[todo.iter().position(|b| !is_space(b))?..];
    let end = rest.iter().position(is_space)?;
    if !matches!(rest[end], b' ' | b'\t') {
        return None;
    }
    match &rest[..end] {
        b"pick" | b"p" => Some(Sequenced::Pick),
        b"revert" => Some(Sequenced::Revert),
        _ => None,
    }
}

/// How a worktree uses a branch.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum UseKind {
    CheckedOut,
    Rebase,
    Bisect,
    /// A stopped `git rebase --update-refs` moves the branch at its end.
    UpdateRefs,
}

/// Where a branch is in use. `place` is "main worktree" or the worktree's folder name under `worktrees/`.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct BranchUse {
    pub place: String,
    /// The worktree's folder, when it can be told.
    pub path: Option<PathBuf>,
    pub kind: UseKind,
    /// The branch as it is stored.
    pub branch: String,
}

impl BranchUse {
    /// "checked out", "rebase in progress" or "bisect in progress".
    pub fn reason(&self) -> &'static str {
        match self.kind {
            UseKind::CheckedOut => "checked out",
            UseKind::Rebase | UseKind::UpdateRefs => "rebase in progress",
            UseKind::Bisect => "bisect in progress",
        }
    }
}

/// What the caller's Git command takes for a use.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum UsesOf {
    /// Everything (asked by a delete and a fetch into the branch).
    Branch,
    /// HEAD on it, or detached while a rebase or a bisect of it runs (asked by a switch and `worktree add`; a
    /// rename asks the same). A branch that a rebase only takes along may be checked out.
    Head,
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// The branch a state file names, as Git reads it (bytes, line ends off): `refs/heads/x`, or `x` alone.
fn branch_named_in(file: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(file).ok()?;
    let end = bytes.iter().rposition(|b| *b != b'\n').map_or(0, |last| last + 1);
    let name = &bytes[..end];
    Some(name.strip_prefix(b"refs/heads/").unwrap_or(name).to_vec())
}

/// The branches `rebase-merge/update-refs` lists: three lines for each reference, its name and two ids. Git takes
/// nothing from a file that is not made so.
fn branches_to_update(file: &Path) -> Vec<Vec<u8>> {
    let Ok(bytes) = std::fs::read(file) else { return Vec::new() };
    let mut lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l)).collect();
    if lines.last().is_some_and(|last| last.is_empty()) {
        lines.pop();
    }
    let is_id = |line: &&[u8]| std::str::from_utf8(line).is_ok_and(crate::parse::is_object_id);
    if !lines.len().is_multiple_of(3) || !lines.chunks(3).all(|record| record[1..].iter().all(is_id)) {
        return Vec::new();
    }
    lines.chunks(3).filter_map(|record| record[0].strip_prefix(b"refs/heads/")).map(<[u8]>::to_vec).collect()
}

/// Whether the main worktree is no checkout: then its HEAD uses no branch.
fn main_is_bare(repo: &Repository) -> bool {
    let bare = |config: std::result::Result<Config, git2::Error>| {
        config.and_then(|config| config.get_bool("core.bare")).unwrap_or(false)
    };
    repo.is_bare() || bare(repo.config()) || {
        let own = repo.commondir().join("config.worktree");
        own.is_file() && bare(Config::open(&own))
    }
}

/// The main worktree in [`BranchUse::place`]; the others have the name of their registration.
const MAIN_PLACE: &str = "main worktree";

/// Who uses `branch`? Reads the main worktree's and every `worktrees/<id>/` folder's own files, as Git does, instead of
/// opening the worktrees (libgit2 skips a worktree whose folder is missing and does not know about rebase or bisect).
/// `include_own` also reports the worktree of `repo` itself (wanted for delete and rename, not for switch).
pub fn branch_uses(repo: &Repository, branch: &str, include_own: bool, asked: UsesOf) -> Result<Vec<BranchUse>> {
    used_branches(repo, include_own, asked)?.of(branch)
}

/// The branches in use (see [`used_branches`]).
pub struct UsedBranches {
    uses: HashMap<Vec<u8>, Vec<BranchUse>>,
    names: std::cell::RefCell<OneBranch>,
}

impl UsedBranches {
    /// The names as the worktrees have them.
    pub fn names(&self) -> impl Iterator<Item = &[u8]> {
        self.uses.keys().map(Vec::as_slice)
    }

    /// The uses of `branch`, also under another name that leads to it on this disk: HEAD can name a branch otherwise than its file.
    /// A name that is a branch of its own is no other one's.
    pub fn of(&self, branch: &str) -> Result<Vec<BranchUse>> {
        let full = format!("refs/heads/{branch}");
        let mut names = self.names.borrow_mut();
        let mut keys: Vec<_> = self.uses.keys().collect();
        keys.sort();
        let mut found = Vec::new();
        for key in keys {
            let is_it = key == branch.as_bytes()
                || match std::str::from_utf8(key) {
                    Ok(name) => names.is_one(&format!("refs/heads/{name}"), &full)?,
                    Err(_) => false,
                };
            if is_it {
                found.extend(self.uses[key].iter().cloned());
            }
        }
        if !found.is_empty() {
            let stored = names.stored(&full)?;
            let stored = stored.strip_prefix("refs/heads/").unwrap_or(branch);
            found.iter_mut().for_each(|found| found.branch = stored.to_string());
        }
        Ok(found)
    }
}

/// Every branch in use, by its name without `refs/heads/`, with its uses (see [`branch_uses`]): the files are read once,
/// for a caller that asks about many branches. A HEAD that cannot be read is an error: its branch may be the one asked for.
/// (Git goes on, and would delete that branch.)
pub fn used_branches(repo: &Repository, include_own: bool, asked: UsesOf) -> Result<UsedBranches> {
    let common = repo.commondir().to_path_buf();
    let mut places: Vec<(String, PathBuf, Option<PathBuf>)> = Vec::new();
    if !main_is_bare(repo) {
        let folder = if common.ends_with(".git") { common.parent() } else { Some(common.as_path()) };
        places.push((MAIN_PLACE.to_string(), common.clone(), folder.map(Path::to_path_buf)));
    }
    let folder = common.join("worktrees");
    let unlisted = |error: std::io::Error| {
        let folder = folder.display();
        git_error(
            format!(
                "fatal: '{folder}' cannot be read ({error}), so the branches in use are not known; nothing was changed"
            ),
            128,
        )
    };
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => Some(entries.collect::<std::io::Result<Vec<_>>>().map_err(unlisted)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(unlisted(error)),
    };
    if let Some(mut ids) = entries {
        ids.retain(|entry| entry.path().is_dir());
        ids.sort_by_key(|e| e.file_name());
        for entry in ids {
            let path = crate::worktree_place::of(&entry.path()).map(|place| place.folder);
            places.push((entry.file_name().to_string_lossy().into_owned(), entry.path(), path));
        }
    }
    let mut found: HashMap<Vec<u8>, Vec<BranchUse>> = HashMap::new();
    for (place, admin, path) in places {
        if !include_own && same_folder(&admin, repo.path()) {
            continue;
        }
        let mut note = |branch: Vec<u8>, kind| {
            found.entry(branch).or_default().push(BranchUse {
                place: place.clone(),
                path: path.clone(),
                kind,
                branch: String::new(),
            });
        };
        let head = match crate::ref_store::head_bytes(&admin) {
            Ok(head) => Some(head),
            // (Git makes the folder of a new worktree before the file)
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(unknown_branch_of(&place, &admin, path.as_deref(), &error.to_string())),
        };
        let content = head.as_deref().unwrap_or_default().trim_ascii();
        let is_id = std::str::from_utf8(content).is_ok_and(crate::parse::is_object_id);
        // (a file of 0 bytes, as a power cut leaves it, is damaged, not missing)
        if head.is_some() && !is_id && !content.starts_with(b"ref: ") {
            return Err(unknown_branch_of(&place, &admin, path.as_deref(), "it holds neither a name nor an id"));
        }
        let symbolic = content.strip_prefix(b"ref: ");
        if let Some(branch) = symbolic.and_then(|name| name.strip_prefix(b"refs/heads/")) {
            note(branch.to_vec(), UseKind::CheckedOut);
        }
        if asked == UsesOf::Head && symbolic.is_some() {
            continue;
        }
        // `git am` has a folder of the same name with `applying` in it
        let state = if admin.join("rebase-apply").exists() { "rebase-apply" } else { "rebase-merge" };
        if !admin.join("rebase-apply").join("applying").exists()
            && let Some(branch) = branch_named_in(&admin.join(state).join("head-name"))
        {
            note(branch, UseKind::Rebase);
        }
        if admin.join("BISECT_LOG").exists()
            && let Some(branch) = branch_named_in(&admin.join("BISECT_START"))
        {
            note(branch, UseKind::Bisect);
        }
        if asked == UsesOf::Branch {
            for branch in branches_to_update(&admin.join("rebase-merge").join("update-refs")) {
                note(branch, UseKind::UpdateRefs);
            }
        }
    }
    Ok(UsedBranches { uses: found, names: OneBranch::read(repo)?.into() })
}

/// The refusal while the branch of a worktree is not known, with the way out. (`git worktree remove --force` is none: it
/// takes a folder whose HEAD file is damaged for no worktree. The app lists such a worktree as locked.)
fn unknown_branch_of(place: &str, admin: &Path, folder: Option<&Path>, why: &str) -> anyhow::Error {
    let (name, way_out) = match folder {
        _ if place == MAIN_PLACE => (place.to_string(), "Repair its HEAD first.".to_string()),
        // (`git worktree prune` does not take it: it is locked)
        _ if super::half_made::is_found(admin) => {
            let name = folder.map_or(place.to_string(), |folder| folder.display().to_string().replace('\\', "/"));
            let way_out = "Creating it was interrupted. Remove what is left of it in this app first.".to_string();
            (format!("worktree '{name}'"), way_out)
        }
        Some(folder) => {
            let folder = folder.display().to_string().replace('\\', "/");
            let way_out = format!(
                "Repair it, or save what you need from '{folder}', delete that folder and run 'git worktree prune'."
            );
            (format!("worktree '{folder}'"), way_out)
        }
        None => {
            (format!("worktree '{place}'"), "Repair it, or run 'git worktree prune' if its folder is gone.".to_string())
        }
    };
    let way_out = match super::kept_modules::warning(admin).filter(|_| place != MAIN_PLACE) {
        Some(warning) => format!("Repair it. {warning}"),
        None => way_out,
    };
    git_error(
        format!(
            "fatal: HEAD of the {name} cannot be read ({why}), so the branch it uses is not known; nothing was \
             changed.\n{way_out}"
        ),
        128,
    )
}

/// The folder Git names in a refusal, with its separators.
pub(crate) fn folder_of(found: Option<&BranchUse>) -> String {
    found
        .and_then(|u| u.path.as_ref())
        .map(|p| p.display().to_string().replace('\\', "/"))
        .unwrap_or_else(|| "another worktree".to_string())
}

/// Git's refusal for a branch in use elsewhere: `fatal: 'x' is already used by worktree at '<path>'` (switch) or
/// `error: cannot delete branch 'x' used by worktree at '<path>'` (delete), exit 128 or 1.
pub fn branch_in_use_error(uses: &[BranchUse], branch: &str, verb: BranchVerb) -> anyhow::Error {
    let branch = uses.first().map_or(branch, |found| &found.branch);
    // Git keeps the last use it finds for a delete, and says a bisect first
    let bisect = uses.iter().find(|u| u.kind == UseKind::Bisect).filter(|_| verb == BranchVerb::Delete);
    let at = folder_of(bisect.or(if verb == BranchVerb::Delete { uses.last() } else { uses.first() }));
    match verb {
        BranchVerb::Switch => git_error(format!("fatal: '{branch}' is already used by worktree at '{at}'"), 128),
        BranchVerb::Delete => {
            let why = if bisect.is_some() { " for bisect" } else { "" };
            git_error(format!("error: cannot delete branch '{branch}' used by worktree at '{at}'{why}"), 1)
        }
        BranchVerb::Rename => {
            git_error(format!("fatal: cannot force update the branch '{branch}' used by worktree at '{at}'"), 128)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchVerb {
    Switch,
    Delete,
    Rename,
}

/// Turns what the attribute reader could not answer into the refusal of the operation (never into "no filter").
pub(crate) fn undecided(operation: &str, decline: &Decline) -> anyhow::Error {
    unsupported_error(
        operation.to_string(),
        format!(
            "the attributes of a file could not be read the way Git reads them ({}); nothing was changed",
            decline.reason()
        ),
    )
}

enum Settings<'c> {
    Own(Config),
    /// Those of the step.
    Of(&'c Config),
}

impl std::ops::Deref for Settings<'_> {
    type Target = Config;

    fn deref(&self) -> &Config {
        match self {
            Settings::Own(config) => config,
            Settings::Of(config) => config,
        }
    }
}

/// One attribute reader for one operation, with the selected Git's system file and the XDG file, in the direction of
/// the operation (see [`ReadOrder`]).
pub(crate) struct FilterCheck<'c> {
    attributes: Attributes,
    settings: Settings<'c>,
    /// `filter=lfs` is no conversion that [`FilterCheck::named`] names: the caller does it.
    lfs_is_done: bool,
}

impl<'c> FilterCheck<'c> {
    /// The same where the working copy of each of the `.gitattributes` files named is treated as absent (see
    /// `Attributes::with_unlinked`).
    pub(crate) fn unlinked(self, paths: Vec<String>) -> Self {
        FilterCheck { attributes: self.attributes.with_unlinked(paths), ..self }
    }

    pub(crate) fn new(git: &Git, repo: &Repository, operation: &str, order: ReadOrder) -> Result<Self> {
        let locations = git.standard_attribute_locations().map_err(|decline| undecided(operation, &decline))?;
        FilterCheck::with_files(repo, operation, locations.system, locations.xdg, order)
    }

    /// The same with the files outside the repository named (the tests, and callers that have them).
    pub(crate) fn with_files(
        repo: &Repository,
        operation: &str,
        system: Option<PathBuf>,
        xdg: Option<PathBuf>,
        order: ReadOrder,
    ) -> Result<Self> {
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|e| super::fatal(&e))?;
        FilterCheck::made(repo, Settings::Own(config), operation, system, xdg, order)
    }

    /// [`FilterCheck::new`] with the settings the caller has read for this step (never from before a hook ran).
    pub(crate) fn with_settings(
        git: &Git,
        repo: &Repository,
        settings: &'c Config,
        operation: &str,
        order: ReadOrder,
    ) -> Result<Self> {
        let locations = git.standard_attribute_locations().map_err(|decline| undecided(operation, &decline))?;
        FilterCheck::made(repo, Settings::Of(settings), operation, locations.system, locations.xdg, order)
    }

    fn made(
        repo: &Repository,
        settings: Settings<'c>,
        operation: &str,
        system: Option<PathBuf>,
        xdg: Option<PathBuf>,
        order: ReadOrder,
    ) -> Result<Self> {
        let workdir = repo.workdir().ok_or_else(|| {
            unsupported_error(operation.to_string(), "the repository has no working folder".to_string())
        })?;
        let info = Some(repo.commondir().join("info").join("attributes"));
        let sources = Sources::new(&settings, system, xdg, info, workdir.to_path_buf(), IndexFallback::Use)
            .map_err(|decline| undecided(operation, &decline))?
            .with_order(order);
        Ok(FilterCheck { attributes: Attributes::new(sources), settings, lfs_is_done: false })
    }

    /// The attributes of `path`, read in this reader's direction, without a filter that does nothing.
    pub(crate) fn resolve(
        &self,
        path: &str,
        index: &dyn IndexBlobs,
    ) -> Result<crate::native_patch::attributes::Resolved, Decline> {
        Ok(filter_commands::without_idle(&self.settings, self.attributes.resolve(path, index)?))
    }

    /// The rules for the files directly in `folder`.
    pub(crate) fn of_folder(
        &self,
        folder: &str,
        index: &dyn IndexBlobs,
    ) -> Result<crate::native_patch::attributes::FolderRules, Decline> {
        self.attributes.of_folder(folder, index)
    }

    /// Whether Git would convert `path` in a way this engine does not apply: with a `filter` driver (Git LFS is the common case)
    /// or a `working-tree-encoding`. libgit2 writes such a file as it is in the repository.
    fn names_conversion(&self, path: &str, index: &dyn IndexBlobs) -> Result<bool, Decline> {
        let resolved = self.resolve(path, index)?;
        let resolved = super::worktree_lfs::without_lfs(resolved, self.lfs_is_done).0;
        Ok(crate::native_patch::convert::unconverted(&resolved).is_some())
    }

    fn named<'a>(
        &self,
        operation: &str,
        paths: impl IntoIterator<Item = &'a str>,
        index: &dyn IndexBlobs,
    ) -> Result<Vec<String>> {
        let mut found = Vec::new();
        for path in paths {
            if self.names_conversion(path, index).map_err(|decline| undecided(operation, &decline))? {
                found.push(path.to_string());
            }
        }
        Ok(found)
    }
}

/// An index, as the attribute reader asks about it: stage 0 of a path, else the "ours" stage of a conflict, with the
/// result of a move laid over it (`after`: a path that a switch writes has its new entry, one it removes has none).
pub(crate) struct IndexView<'a> {
    repo: &'a Repository,
    index: &'a Index,
    after: HashMap<String, Option<(Oid, u32)>>,
}

impl<'a> IndexView<'a> {
    pub(crate) fn new(repo: &'a Repository, index: &'a Index) -> IndexView<'a> {
        IndexView { repo, index, after: HashMap::new() }
    }

    /// The index a switch to the target of `changes` will have: the `.gitattributes` files of the move are the
    /// target's, every other one is what the index holds now (a staged change of it is carried over).
    pub(crate) fn after_switch(repo: &'a Repository, index: &'a Index, changes: &[Change]) -> IndexView<'a> {
        let after = changes
            .iter()
            .filter(|change| change.path == ".gitattributes" || change.path.ends_with("/.gitattributes"))
            .map(|change| (change.path.clone(), change.new))
            .collect();
        IndexView { repo, index, after }
    }
}

impl IndexBlobs for IndexView<'_> {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline> {
        let found = match self.after.get(path) {
            Some(None) => return Ok(IndexBlob::Removed),
            Some(Some(entry)) => Some(*entry),
            None => self
                .index
                .get_path(Path::new(path), 0)
                .or_else(|| self.index.get_path(Path::new(path), 2))
                .map(|entry| (entry.id, entry.mode)),
        };
        attribute_blob_of(self.repo, path, found)
    }
}

/// The same for the engine's own reading of the index file.
pub(crate) struct FileView<'a>(pub &'a Repository, pub &'a crate::index::IndexFile);

impl IndexBlobs for FileView<'_> {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline> {
        let FileView(repo, index) = self;
        let first = index.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
        let mut of_path = index.entries[first..].iter().take_while(|entry| entry.path == path);
        let found = match of_path.find(|entry| matches!(entry.stage, 0 | 2)) {
            Some(entry) => Some((index.oid(entry).map_err(|error| Decline::new(error.to_string()))?, entry.mode)),
            None => None,
        };
        attribute_blob_of(repo, path, found)
    }
}

/// The same for `.gitattributes` files that were picked out of an index, by their path: object and mode of stage 0, else of
/// stage 2.
pub(crate) struct PickedView<'a>(pub &'a Repository, pub &'a HashMap<Vec<u8>, (Oid, u32)>);

impl IndexBlobs for PickedView<'_> {
    fn attribute_blob(&self, path: &str) -> Result<IndexBlob, Decline> {
        attribute_blob_of(self.0, path, self.1.get(path.as_bytes()).copied())
    }
}

fn attribute_blob_of(repo: &Repository, path: &str, found: Option<(Oid, u32)>) -> Result<IndexBlob, Decline> {
    let Some((id, mode)) = found else { return Ok(IndexBlob::Absent) };
    if mode & 0o170000 != 0o100000 {
        return Ok(IndexBlob::Other);
    }
    let (size, kind) = repo
        .odb()
        .and_then(|odb| odb.read_header(id))
        .map_err(|error| Decline::new(format!("the index's {path} could not be read ({error})")))?;
    if kind != ObjectType::Blob || size as u64 > SMALL_WORKING_FILE_LIMIT {
        return Err(Decline::new(format!("the index's {path} is not a small file")));
    }
    let blob =
        repo.find_blob(id).map_err(|error| Decline::new(format!("the index's {path} could not be read ({error})")))?;
    Ok(IndexBlob::Regular(blob.content().to_vec()))
}

pub(crate) fn refuse_named(operation: &str, found: &[String]) -> Result<()> {
    if found.is_empty() {
        return Ok(());
    }
    let shown: Vec<&str> = found.iter().take(3).map(String::as_str).collect();
    Err(unsupported_error(
        operation.to_string(),
        format!(
            "{} {} a filter or working-tree-encoding attribute (Git LFS, a clean/smudge filter or a text encoding), \
             which is not applied here: {}{}; nothing was changed",
            found.len(),
            if found.len() == 1 { "path has" } else { "paths have" },
            shown.join(", "),
            if found.len() > 3 { ", ..." } else { "" }
        ),
    ))
}

/// [`refuse_filtered_staging`] for files whose Git LFS filter the caller does itself, and whose settings it checks.
pub(crate) fn refuse_filtered_staging_but_lfs(
    git: &Git,
    repo: &Repository,
    index: &Index,
    operation: &str,
    paths: &[&str],
) -> Result<()> {
    let mut check = FilterCheck::new(git, repo, operation, ReadOrder::FileThenIndex)?;
    check.lfs_is_done = true;
    refuse_named(operation, &check.named(operation, paths.iter().copied(), &IndexView::new(repo, index))?)
}

/// Staging: refuses when one of `paths` has a `filter` or a `working-tree-encoding`, read the way `git add` reads
/// attributes (the working file first, then the index, here the one under the lock).
pub(crate) fn refuse_filtered_staging(
    git: &Git,
    repo: &Repository,
    index: &Index,
    operation: &str,
    paths: &[&str],
) -> Result<()> {
    let check = FilterCheck::new(git, repo, operation, ReadOrder::FileThenIndex)?;
    refuse_named(operation, &check.named(operation, paths.iter().copied(), &IndexView::new(repo, index))?)
}

/// A switch: the files it writes are converted by the rules of the target (read the way checkout reads them: the index
/// the switch is building first, then the working file), and the files it replaces or removes are compared with the
/// rules the index has now. Any of them naming a conversion, or any attribute that cannot be read, refuses the switch.
/// (The branch switch has the writer's own proof, `worktree_guard`; worktree add asks this before it makes
/// anything, and does Git LFS itself.)
pub(crate) fn refuse_filtered_switch(
    git: &Git,
    repo: &Repository,
    index: &Index,
    operation: &str,
    changes: &[Change],
) -> Result<()> {
    let regular = |entry: Option<(Oid, u32)>| entry.is_some_and(|(_, mode)| mode & 0o170000 == 0o100000);
    let mut written = FilterCheck::new(git, repo, operation, ReadOrder::IndexThenFile)?;
    written.lfs_is_done = repo.config().is_ok_and(|config| crate::lfs::settings::foreign(&config).is_none());
    let mut found = written.named(
        operation,
        changes.iter().filter(|change| regular(change.new)).map(|change| change.path.as_str()),
        &IndexView::after_switch(repo, index, changes),
    )?;
    let replaced = FilterCheck::new(git, repo, operation, ReadOrder::FileThenIndex)?;
    for path in replaced.named(
        operation,
        changes.iter().filter(|change| regular(change.old)).map(|change| change.path.as_str()),
        &IndexView::new(repo, index),
    )? {
        if !found.contains(&path) {
            found.push(path);
        }
    }
    refuse_named(operation, &found)
}

/// For a switch: a `.gitattributes` the move changes whose old or new text gives a file a `filter` or a
/// `working-tree-encoding` is refused, because it can change the meaning of paths the move does not write.
pub fn refuse_attribute_files_naming_filters(repo: &Repository, operation: &str, changes: &[Change]) -> Result<()> {
    let config = LazyCell::new(|| repo.config().ok());
    for change in changes.iter().filter(|change| change.path.ends_with(".gitattributes")) {
        for (id, _) in [change.old, change.new].into_iter().flatten() {
            let blob = repo.find_object(id, Some(ObjectType::Blob)).ok().and_then(|object| object.into_blob().ok());
            if blob.is_some_and(|blob| gives_a_conversion(blob.content(), &|| config.as_ref())) {
                return Err(unsupported_error(
                    operation,
                    format!(
                        "{} names a filter or working-tree-encoding attribute (Git LFS, a clean/smudge filter or a \
                         text encoding), which is not applied here; nothing was changed",
                        change.path
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Whether a line of the attributes file `text` gives any file a filter that does something or an encoding. (Git LFS is built
/// in: its filter is no reason, unless the settings name another program.)
fn gives_a_conversion<'c>(text: &[u8], settings: &dyn Fn() -> Option<&'c Config>) -> bool {
    let lines = AttributeLines::read(text, true, false);
    let counts = |name: &str| match settings() {
        Some(config) if name == crate::lfs::settings::FILTER => crate::lfs::settings::foreign(config).is_some(),
        Some(config) => filter_commands::counts(config, name),
        None => true,
    };
    let mentions = |word: &[u8]| text.windows(word.len()).any(|part| part == word);
    // (how Git reads a file with a NUL is not followed)
    text.contains(&0) && (mentions(b"filter") || mentions(b"working-tree-encoding"))
        || lines.given("filter").any(|setting| matches!(setting, Setting::Value(name) if counts(name)))
        || lines.given("working-tree-encoding").any(|setting| convert::encoding_of(setting.clone()).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A filter named only in the selected Git's system file, or only in the XDG file, counts like one in the
    /// repository, in both directions; a global file that is unreadable refuses instead of saying "no filter".
    #[test]
    fn a_filter_in_a_file_outside_the_repository_is_found() {
        let folder = std::env::temp_dir().join(format!("simplegit-guards-attrs-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let repo = Repository::init(folder.join("repo")).unwrap();
        repo.config().unwrap().set_str("filter.other.clean", "cat").unwrap();
        let system = folder.join("system-attributes");
        let xdg = folder.join("xdg-attributes");
        std::fs::write(&system, "*.big filter=lfs\n\"my file.txt\" working-tree-encoding=utf-16\n").unwrap();
        std::fs::write(&xdg, "*.xdg filter=other\n").unwrap();
        let index = repo.index().unwrap();
        for order in [ReadOrder::FileThenIndex, ReadOrder::IndexThenFile] {
            let check = FilterCheck::with_files(&repo, "test", Some(system.clone()), Some(xdg.clone()), order)
                .map_err(|e| e.to_string())
                .unwrap();
            let view = IndexView::new(&repo, &index);
            let found = check
                .named("test", ["a.big", "b.txt", "my file.txt", "c.xdg", "d.big.txt"], &view)
                .map_err(|e| e.to_string())
                .unwrap();
            assert_eq!(found, ["a.big", "my file.txt", "c.xdg"], "{order:?}");
        }
        // A system file that is not a readable file (a folder) is "not there", as for Git; one with a NUL is refused.
        std::fs::write(&system, b"*.big filter=lfs\0\n").unwrap();
        let check = FilterCheck::with_files(&repo, "test", Some(system.clone()), None, ReadOrder::FileThenIndex)
            .map_err(|e| e.to_string())
            .unwrap();
        let error = check.named("test", ["a.big"], &IndexView::new(&repo, &index)).expect_err("unreadable");
        assert!(error.to_string().contains("could not be read the way Git reads them"), "{error}");
        drop((check, index, repo));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn comment_characters() {
        assert_eq!(comment_char_of("#"), Some(b'#'));
        assert_eq!(comment_char_of(";"), Some(b';'));
        assert_eq!(comment_char_of("auto"), None);
        assert_eq!(comment_char_of("//"), None);
        assert_eq!(comment_char_of(" "), None);
    }
}
