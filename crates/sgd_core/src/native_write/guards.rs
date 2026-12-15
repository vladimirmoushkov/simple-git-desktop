//! What libgit2 cannot do exactly like Git is refused before the first file or ref is touched, naming the setting or
//! situation. Each refusal is an [`Unsupported`](crate::Unsupported) error, except the ones Git itself raises (a branch
//! in use elsewhere, a conflict), which carry Git's own words and exit code.

use super::checkout_guards::Change;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{AttrCheckFlags, AttrValue, Config, ErrorCode, ObjectType, Repository, RepositoryState};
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

/// Paths (of `paths`) that a `filter` or a `working-tree-encoding` attribute applies to: staging, checkout and switch
/// refuse these (owner decision 5; LFS is the common case; libgit2 writes such a file as it is in the repository,
/// UTF-8, where Git converts it). The attributes are read the way Git reads them for the working tree and the index.
pub fn filtered_paths<'a>(repo: &Repository, paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut found = Vec::new();
    for path in paths {
        let named = ["filter", "working-tree-encoding"].iter().any(|attribute| {
            let value = repo.get_attr(Path::new(path), attribute, AttrCheckFlags::INDEX_THEN_FILE).ok().flatten();
            matches!(AttrValue::from_string(value), AttrValue::String(_))
        });
        if named {
            found.push(path.to_string());
        }
    }
    found
}

pub fn refuse_filtered(repo: &Repository, operation: &str, paths: &[String]) -> Result<()> {
    let found = filtered_paths(repo, paths.iter().map(String::as_str));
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

/// For a switch: the paths the move changes, plus a check of the `.gitattributes` files among them whose old or new
/// text names a `filter` or a `working-tree-encoding`, which can change the meaning of paths this scan did not look at.
pub fn switch_paths(repo: &Repository, changes: &[Change]) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for change in changes {
        if change.path.ends_with(".gitattributes") {
            for (id, _) in [change.old, change.new].into_iter().flatten() {
                let named =
                    repo.find_object(id, Some(ObjectType::Blob)).ok().and_then(|o| o.into_blob().ok()).is_some_and(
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
        paths.push(change.path.clone());
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comment_characters() {
        assert_eq!(comment_char_of("#"), Some(b'#'));
        assert_eq!(comment_char_of(";"), Some(b';'));
        assert_eq!(comment_char_of("auto"), None);
        assert_eq!(comment_char_of("//"), None);
        assert_eq!(comment_char_of(" "), None);
    }
}
