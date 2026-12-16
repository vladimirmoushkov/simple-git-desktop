//! What libgit2 cannot do exactly like Git is refused before the first file or ref is touched, naming the setting or
//! situation. Each refusal is an [`Unsupported`](crate::Unsupported) error, except the ones Git itself raises (a branch
//! in use elsewhere, a conflict), which carry Git's own words and exit code.

use super::checkout_guards::Change;
use crate::Git;
use crate::native::SMALL_WORKING_FILE_LIMIT;
use crate::native_patch::attributes::{Attributes, IndexBlob, IndexBlobs, IndexFallback, ReadOrder, Setting, Sources};
use crate::process::{Decline, git_error, unsupported_error};
use anyhow::Result;
use git2::{Config, ErrorCode, Index, ObjectType, Oid, Repository, RepositoryState};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn flag(config: &Config, key: &str) -> bool {
    config.get_bool(key).unwrap_or(false)
}

/// The first setting that makes a commit differ from Git's, with the reason, or None. Owner decision 6: signing,
/// a commit encoding other than UTF-8, `commit.cleanup=scissors`, and (with `commit.cleanup=strip`, the only mode in
/// which the comment character matters for a message given on the command line) a comment character that is `auto`
/// or longer than one ASCII character. A signing setting that is on, or that cannot be read as a boolean (Git stops
/// the commit for it), is refused: it must never produce an unsigned commit.
pub fn unsupported_commit_setting(config: &Config) -> Option<(String, String)> {
    match config.get_bool("commit.gpgsign") {
        Ok(true) => {
            return Some((
                "commit.gpgSign".into(),
                "commit.gpgSign is on, and signed commits are not available yet (the commit would be unsigned)".into(),
            ));
        }
        Ok(false) => {}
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
    if let Ok(encoding) = config.get_string("i18n.commitencoding")
        && !encoding.eq_ignore_ascii_case("utf-8")
        && !encoding.eq_ignore_ascii_case("utf8")
    {
        return Some((
            "i18n.commitEncoding".into(),
            format!("i18n.commitEncoding is {encoding}, and only UTF-8 commits can be made here"),
        ));
    }
    let cleanup = config.get_string("commit.cleanup").ok();
    if cleanup.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("scissors")) {
        return Some(("commit.cleanup".into(), "commit.cleanup is scissors, which is not available yet".into()));
    }
    if cleanup.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("strip")) {
        let setting = config
            .get_string("core.commentstring")
            .map(|v| ("core.commentString", v))
            .or_else(|_| config.get_string("core.commentchar").map(|v| ("core.commentChar", v)));
        if let Ok((key, value)) = setting
            && comment_char_of(&value).is_none()
        {
            return Some((
                key.into(),
                format!(
                    "{key} is {value:?}; with commit.cleanup=strip only a single ASCII character can be used for the \
                     commit message"
                ),
            ));
        }
    }
    None
}

/// The one byte libgit2's `message_prettify` can strip lines by.
pub(crate) fn comment_char_of(setting: &str) -> Option<u8> {
    match setting.as_bytes() {
        [byte] if byte.is_ascii() && !byte.is_ascii_whitespace() => Some(*byte),
        _ => None,
    }
}

/// The comment character of `config` (`#` unless set); `None` when the setting cannot be reproduced.
pub(crate) fn comment_char(config: &Config) -> Option<u8> {
    match config.get_string("core.commentstring").or_else(|_| config.get_string("core.commentchar")) {
        Ok(value) => comment_char_of(&value),
        Err(_) => Some(b'#'),
    }
}

/// A setting that is present without a value (`[core]` then `commentChar` on a line of its own) is a Git error for a
/// string variable, and libgit2 hands the value over as an empty string or, for its regular-expression calls
/// (`remove_multivar`, `set_multivar`), dereferences the missing value and crashes the process. The engine never
/// calls those, and refuses by name when one of the settings it reads is in that state.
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
                    "{name} is set without a value; Git stops for that, and this engine does not guess what was meant"
                ),
            ));
        }
    }
    Ok(())
}

/// The settings a commit reads as strings.
pub const COMMIT_STRING_SETTINGS: [&str; 6] =
    ["commit.cleanup", "core.commentchar", "core.commentstring", "i18n.commitencoding", "user.name", "user.email"];

pub fn refuse_commit_settings(repo: &Repository, operation: &str) -> Result<()> {
    let config = repo.config()?;
    refuse_valueless(&config, operation, &COMMIT_STRING_SETTINGS)?;
    match unsupported_commit_setting(&config) {
        Some((_, reason)) => Err(unsupported_error(operation.to_string(), reason)),
        None => Ok(()),
    }
}

/// libgit2's checkout has no sparse-checkout code: it writes files outside the cone that `git switch` does not.
pub fn refuse_sparse_checkout(repo: &Repository, operation: &str) -> Result<()> {
    let config = repo.config()?;
    for key in ["core.sparsecheckout", "core.sparsecheckoutcone"] {
        if flag(&config, key) {
            return Err(unsupported_error(
                operation.to_string(),
                "core.sparseCheckout is on in this repository, which is not supported yet; nothing was changed",
            ));
        }
    }
    Ok(())
}

/// A commit is only made in a clean state or in the middle of a merge or a bisect. A rebase, cherry-pick, revert or
/// mailbox apply has its own rules for the message and the author, which are not reproduced here.
pub fn refuse_state_for_commit(repo: &Repository) -> Result<()> {
    let what = match repo.state() {
        RepositoryState::Clean | RepositoryState::Merge | RepositoryState::Bisect => return Ok(()),
        RepositoryState::Revert | RepositoryState::RevertSequence => "a revert is in progress",
        RepositoryState::CherryPick | RepositoryState::CherryPickSequence => "a cherry-pick is in progress",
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
        RepositoryState::Clean | RepositoryState::Bisect => return Ok(()),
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

/// Where a branch is in use. `place` is "main worktree" or the worktree's folder name under `worktrees/`.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct BranchUse {
    pub place: String,
    /// The worktree's folder, when it can be told.
    pub path: Option<PathBuf>,
    /// "checked out", "rebase in progress" or "bisect in progress".
    pub reason: &'static str,
}

fn text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// Who uses `branch`? Reads the main worktree's and every `worktrees/<id>/` folder's own files the way Git does,
/// instead of opening the worktrees (libgit2 skips a worktree whose folder is missing and does not know about rebase
/// or bisect). `include_own` also reports the worktree of `repo` itself (wanted for delete and rename, not for
/// switch).
pub fn branch_uses(repo: &Repository, branch: &str, include_own: bool) -> Vec<BranchUse> {
    let full = format!("refs/heads/{branch}");
    let common = repo.commondir().to_path_buf();
    let main_path = common.parent().map(Path::to_path_buf);
    let mut places: Vec<(String, PathBuf, Option<PathBuf>)> =
        vec![("main worktree".to_string(), common.clone(), main_path)];
    if let Ok(entries) = std::fs::read_dir(common.join("worktrees")) {
        let mut ids: Vec<_> = entries.flatten().filter(|e| e.path().is_dir()).collect();
        ids.sort_by_key(|e| e.file_name());
        for entry in ids {
            let path = text(&entry.path().join("gitdir"))
                .map(|g| PathBuf::from(g.trim_end_matches(".git").trim_end_matches(['/', '\\'])));
            places.push((entry.file_name().to_string_lossy().into_owned(), entry.path(), path));
        }
    }
    let mut found = Vec::new();
    for (place, admin, path) in places {
        if !include_own && same_folder(&admin, repo.path()) {
            continue;
        }
        if text(&admin.join("HEAD")).as_deref().and_then(|h| h.strip_prefix("ref: ")) == Some(full.as_str()) {
            found.push(BranchUse { place: place.clone(), path: path.clone(), reason: "checked out" });
        }
        for state in ["rebase-merge", "rebase-apply"] {
            if text(&admin.join(state).join("head-name")).as_deref() == Some(full.as_str()) {
                found.push(BranchUse { place: place.clone(), path: path.clone(), reason: "rebase in progress" });
            }
        }
        if let Some(start) = text(&admin.join("BISECT_START"))
            && (start == branch || start == full)
        {
            found.push(BranchUse { place: place.clone(), path: path.clone(), reason: "bisect in progress" });
        }
    }
    found
}

/// Git's refusal for a branch in use elsewhere: `fatal: 'x' is already used by worktree at '<path>'` (switch) or
/// `error: cannot delete branch 'x' used by worktree at '<path>'` (delete), exit 128 or 1.
pub fn branch_in_use_error(uses: &[BranchUse], branch: &str, verb: BranchVerb) -> anyhow::Error {
    let at = uses
        .first()
        .and_then(|u| u.path.as_ref())
        .map(|p| p.display().to_string().replace('\\', "/"))
        .unwrap_or_else(|| "another worktree".to_string());
    match verb {
        BranchVerb::Switch => git_error(format!("fatal: '{branch}' is already used by worktree at '{at}'"), 128),
        BranchVerb::Delete => {
            git_error(format!("error: cannot delete branch '{branch}' used by worktree at '{at}'"), 1)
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

/// The attribute names whose value Git turns into a conversion this engine does not apply: a `filter` driver (Git LFS
/// is the common case) and a `working-tree-encoding`. libgit2 writes such a file as it is in the repository, where Git
/// converts it.
const CONVERSION_ATTRIBUTES: [&str; 2] = ["filter", "working-tree-encoding"];

/// Turns what the attribute reader could not answer into the refusal of the operation (never into "no filter").
fn undecided(operation: &str, decline: &Decline) -> anyhow::Error {
    unsupported_error(
        operation.to_string(),
        format!(
            "the attributes of a file could not be read the way Git reads them ({}); nothing was changed",
            decline.reason()
        ),
    )
}

/// One attribute reader for one operation, with the selected Git's system file and the XDG file, in the direction of
/// the operation (see [`ReadOrder`]).
pub(crate) struct FilterCheck {
    attributes: Attributes,
}

impl FilterCheck {
    pub(crate) fn new(git: &Git, repo: &Repository, operation: &str, order: ReadOrder) -> Result<FilterCheck> {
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
    ) -> Result<FilterCheck> {
        let config = repo.config().and_then(|mut config| config.snapshot()).map_err(|e| super::fatal(&e))?;
        let workdir = repo.workdir().ok_or_else(|| {
            unsupported_error(operation.to_string(), "the repository has no working folder".to_string())
        })?;
        let info = Some(repo.commondir().join("info").join("attributes"));
        let sources = Sources::new(&config, system, xdg, info, workdir.to_path_buf(), IndexFallback::Use)
            .map_err(|decline| undecided(operation, &decline))?
            .with_order(order);
        Ok(FilterCheck { attributes: Attributes::new(sources) })
    }

    /// Whether Git would convert `path` (a `filter` or a `working-tree-encoding` with a value).
    fn names_conversion(&self, path: &str, index: &dyn IndexBlobs) -> Result<bool, Decline> {
        let resolved = self.attributes.resolve(path, index)?;
        Ok(CONVERSION_ATTRIBUTES.iter().any(|name| matches!(resolved.get(name), Setting::Value(_))))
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
        let Some((id, mode)) = found else { return Ok(IndexBlob::Absent) };
        if mode & 0o170000 != 0o100000 {
            return Ok(IndexBlob::Other);
        }
        let (size, kind) = self
            .repo
            .odb()
            .and_then(|odb| odb.read_header(id))
            .map_err(|error| Decline::new(format!("the index's {path} could not be read ({error})")))?;
        if kind != ObjectType::Blob || size as u64 > SMALL_WORKING_FILE_LIMIT {
            return Err(Decline::new(format!("the index's {path} is not a small file")));
        }
        let blob = self
            .repo
            .find_blob(id)
            .map_err(|error| Decline::new(format!("the index's {path} could not be read ({error})")))?;
        Ok(IndexBlob::Regular(blob.content().to_vec()))
    }
}

fn refuse_named(operation: &str, found: &[String]) -> Result<()> {
    if found.is_empty() {
        return Ok(());
    }
    let shown: Vec<&str> = found.iter().take(3).map(String::as_str).collect();
    Err(unsupported_error(
        operation.to_string(),
        format!(
            "{} {} a filter or working-tree-encoding attribute (Git LFS, a clean/smudge filter or a text encoding), \
             which is not applied yet: {}{}; nothing was changed",
            found.len(),
            if found.len() == 1 { "path has" } else { "paths have" },
            shown.join(", "),
            if found.len() > 3 { ", ..." } else { "" }
        ),
    ))
}

/// The attributes that change how a file's bytes come out on the disk.
const CONVERSION_RULES: [&str; 6] = ["text", "eol", "crlf", "ident", "filter", "working-tree-encoding"];

/// The four that libgit2 itself applies (it runs no filter driver and no encoding).
const LIBGIT2_APPLIES: [&str; 4] = ["text", "eol", "crlf", "ident"];

fn same_setting(setting: &Setting, value: &git2::AttrValue<'_>) -> bool {
    match (setting, value) {
        (Setting::Set, git2::AttrValue::True) | (Setting::Unset, git2::AttrValue::False) => true,
        (Setting::Unspecified, git2::AttrValue::Unspecified) => true,
        (Setting::Value(a), git2::AttrValue::String(b)) => a == b,
        (Setting::Value(a), git2::AttrValue::Bytes(b)) => a.as_bytes() == *b,
        _ => false,
    }
}

/// A switch that would write, replace or remove files with conversion rules that libgit2 and Git read differently.
///
/// libgit2 converts the files it writes (and compares the files it replaces) by `text`, `eol`, `crlf` and `ident`, read
/// with the flags its checkout uses: the working `.gitattributes` first, then the index, from the files as they are
/// now. Git reads the target's rules, index first. Where they differ the bytes on the disk come out wrong, so:
/// - a file the move writes is refused when its rules change between the branches, or when libgit2's answer is not the
///   matcher's answer for the target (quoted patterns, `!` lines, an unstaged working rule, a rule that arrives with
///   the target);
/// - a file the move replaces or removes is refused when libgit2's answer is not the matcher's answer for the rules of
///   the branch being left, because a wrong conversion makes a changed file look unchanged.
///
/// Refused until the switch writes files with the shared converter.
pub(crate) fn refuse_changed_conversion_rules(
    git: &Git,
    repo: &Repository,
    index: &Index,
    operation: &str,
    changes: &[Change],
) -> Result<()> {
    let regular = |entry: Option<(Oid, u32)>| entry.is_some_and(|(_, mode)| mode & 0o170000 == 0o100000);
    let target = FilterCheck::new(git, repo, operation, ReadOrder::IndexThenFile)?;
    // libgit2 writes by what the index says now, before the move updates it
    let current = FilterCheck::new(git, repo, operation, ReadOrder::IndexThenFile)?;
    // Git reads the files it compares (status, a clean check) file first
    let leaving = FilterCheck::new(git, repo, operation, ReadOrder::FileThenIndex)?;
    let after = IndexView::after_switch(repo, index, changes);
    let now = IndexView::new(repo, index);
    let libgit2_says = |path: &str, name: &str| -> Result<git2::AttrValue<'_>> {
        let raw = repo
            .get_attr_bytes(Path::new(path), name, git2::AttrCheckFlags::FILE_THEN_INDEX)
            .map_err(|e| super::fatal(&e))?;
        Ok(git2::AttrValue::from_bytes(raw))
    };
    let mut changed: Vec<&str> = Vec::new();
    let mut misread: Vec<String> = Vec::new();
    for change in changes {
        if regular(change.new) {
            let wanted = target.attributes.resolve(&change.path, &after).map_err(|d| undecided(operation, &d))?;
            let have = current.attributes.resolve(&change.path, &now).map_err(|d| undecided(operation, &d))?;
            if CONVERSION_RULES.iter().any(|name| wanted.get(name) != have.get(name)) {
                changed.push(change.path.as_str());
            }
            for name in LIBGIT2_APPLIES {
                if !same_setting(&wanted.get(name), &libgit2_says(&change.path, name)?) {
                    misread.push(format!("{} ({name})", change.path));
                    break;
                }
            }
        }
        if regular(change.old) {
            let kept = leaving.attributes.resolve(&change.path, &now).map_err(|d| undecided(operation, &d))?;
            for name in LIBGIT2_APPLIES {
                if !same_setting(&kept.get(name), &libgit2_says(&change.path, name)?) {
                    misread.push(format!("{} ({name})", change.path));
                    break;
                }
            }
        }
    }
    let list = |paths: Vec<&str>| {
        format!(
            "{}{}",
            paths.iter().take(3).copied().collect::<Vec<_>>().join(", "),
            if paths.len() > 3 { ", ..." } else { "" }
        )
    };
    if !changed.is_empty() {
        return Err(unsupported_error(
            operation.to_string(),
            format!(
                "the branch you are switching to has other line-ending or conversion rules (text, eol, ident, filter) \
                 for {} {}: {}; files would be written by the old rules; nothing was changed",
                changed.len(),
                if changed.len() == 1 { "file" } else { "files" },
                list(changed)
            ),
        ));
    }
    if !misread.is_empty() {
        let shown: Vec<&str> = misread.iter().map(String::as_str).collect();
        return Err(unsupported_error(
            operation.to_string(),
            format!(
                "libgit2 and Git read the line-ending rules (text, eol, crlf, ident) of {} {} differently: {}; the \
                 bytes on the disk would come out wrong; nothing was changed",
                misread.len(),
                if misread.len() == 1 { "file" } else { "files" },
                list(shown)
            ),
        ));
    }
    Ok(())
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
pub(crate) fn refuse_filtered_switch(
    git: &Git,
    repo: &Repository,
    index: &Index,
    operation: &str,
    changes: &[Change],
) -> Result<()> {
    let regular = |entry: Option<(Oid, u32)>| entry.is_some_and(|(_, mode)| mode & 0o170000 == 0o100000);
    let written = FilterCheck::new(git, repo, operation, ReadOrder::IndexThenFile)?;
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

/// For a switch: a `.gitattributes` the move changes whose old or new text names a `filter` or a
/// `working-tree-encoding` is refused, because it can change the meaning of paths the move does not write.
pub fn refuse_attribute_files_naming_filters(repo: &Repository, changes: &[Change]) -> Result<()> {
    for change in changes.iter().filter(|change| change.path.ends_with(".gitattributes")) {
        for (id, _) in [change.old, change.new].into_iter().flatten() {
            let named = repo.find_object(id, Some(ObjectType::Blob)).ok().and_then(|o| o.into_blob().ok()).is_some_and(
                |blob| {
                    let text = String::from_utf8_lossy(blob.content());
                    text.contains("filter") || text.contains("working-tree-encoding")
                },
            );
            if named {
                return Err(unsupported_error(
                    "switch branches",
                    format!(
                        "{} names a filter or working-tree-encoding attribute (Git LFS, a clean/smudge filter or a \
                         text encoding), which is not applied yet; nothing was changed",
                        change.path
                    ),
                ));
            }
        }
    }
    Ok(())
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
