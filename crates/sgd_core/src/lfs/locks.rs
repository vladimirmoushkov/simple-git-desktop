//! `lfs.locksverify`: before a push the server is asked which files other people have locked. One that the new commits change
//! stops the push, before anything is uploaded or sent. (Measured with the pushes of git-lfs 3.8.1.)

use super::batch;
use super::http::{Client, NoBatch, Trouble};
use super::store::named;
use crate::native_patch::attributes::{ReadOrder, Setting};
use crate::native_write::guards::FilterCheck;
use crate::native_write::worktree_guard::TreeRules;
use crate::process::git_error;
use crate::{Cancel, Git};
use anyhow::Result;
use git2::{Oid, Repository};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

/// The bounds of a whole list. Some servers give 50 locks a page, and 100,000 locks with paths of 1,000 characters are about
/// 105 MB. (One page has a bound of its own, `batch::LONGEST_ANSWER`.)
const MOST_PAGES: usize = 10_000;
const MOST_BYTES: usize = 256 * 1024 * 1024;
const LONGEST_NAME: usize = 80;
const LOCKABLE: &str = "lockable";

/// Files that others have locked, and who has.
type Locked = BTreeMap<String, String>;

/// Ends with an error when one of the files that `changes` finds is locked by somebody else. `may_change` says which paths the
/// push can change at all, some too many: only locks on these are kept, so a very long list takes the memory of one page.
/// `changes` gets the kept ones. Neither is asked without a lock that it is about.
pub(crate) fn verify(
    client: &Client<'_>,
    reference: Option<&str>,
    cancel: &Cancel,
    may_change: impl Fn() -> Result<HashSet<String>>,
    changes: impl FnOnce(&Locked) -> Result<Vec<String>>,
) -> Result<()> {
    let locked = of_others(client, reference, cancel, may_change)?;
    if locked.is_empty() {
        return Ok(());
    }
    let changed = changes(&locked)?;
    if changed.is_empty() {
        return Ok(());
    }
    let files: Vec<String> = changed
        .iter()
        .map(|path| match locked.get(path).filter(|who| !who.is_empty()) {
            Some(who) => format!("{} (by {who})", shown(path)),
            None => shown(path),
        })
        .collect();
    let they = if files.len() == 1 { "it is" } else { "they are" };
    Err(git_error(
        format!(
            "fatal: Git LFS: the commits to push change files that somebody else has locked on {}: {}. Nothing was pushed. \
             Push again when {they} unlocked.",
            client.host(),
            named(&files)
        ),
        128,
    ))
}

fn of_others(
    client: &Client<'_>,
    reference: Option<&str>,
    cancel: &Cancel,
    may_change: impl Fn() -> Result<HashSet<String>>,
) -> Result<Locked> {
    let mut locked = Locked::new();
    let mut paths = None;
    let mut bytes = 0;
    let mut cursor: Option<String> = None;
    // (one of the pages before, a later one each time their number has doubled: every circle comes past it)
    let mut before: Option<String> = None;
    for page in 0..MOST_PAGES {
        cancel.check()?;
        let mut body = json!({});
        if let Some(reference) = reference {
            body["ref"] = json!({ "name": reference });
        }
        if let Some(cursor) = &cursor {
            body["cursor"] = json!(cursor);
        }
        let text = match client.locks(&body.to_string()) {
            Ok(text) => text,
            // (a server without locks: nobody can have locked a file there)
            Err(NoBatch::Failed(failed)) if page == 0 && matches!(failed.status, 404 | 501) => return Ok(locked),
            Err(NoBatch::Failed(failed)) => return Err(failed.error),
            Err(NoBatch::Trouble(Trouble::Cancelled)) => return Err(crate::Cancelled.into()),
            Err(NoBatch::Trouble(Trouble::Lost)) => {
                return Err(unknown(client, "could not connect to it, or the connection was lost"));
            }
            Err(NoBatch::Trouble(Trouble::Silent)) => return Err(unknown(client, "it does not answer")),
            Err(NoBatch::Trouble(Trouble::Final(error))) => return Err(error),
        };
        bytes += text.len();
        if bytes > MOST_BYTES {
            break;
        }
        let (theirs, next) = read(&text).ok_or_else(|| unknown(client, "its answer is no list of locks"))?;
        if !theirs.is_empty() {
            let paths = match &mut paths {
                Some(paths) => paths,
                none => none.insert(may_change()?),
            };
            locked.extend(theirs.into_iter().filter(|(path, _)| paths.contains(path)));
        }
        if next.is_none() {
            return Ok(locked);
        }
        if next == cursor || next == before {
            return Err(unknown(client, "its list of locks has no end"));
        }
        if page.is_power_of_two() {
            before.clone_from(&next);
        }
        cursor = next;
    }
    Err(unknown(client, "its list of locks is too long"))
}

fn unknown(client: &Client<'_>, why: &str) -> anyhow::Error {
    git_error(
        format!(
            "fatal: Git LFS: {} did not say which files are locked (lfs.locksverify is set): {why}. Nothing was pushed.{}",
            client.host(),
            client.not_over_ssh()
        ),
        128,
    )
}

/// What is used of a page. The rest is skipped, not kept: a page of nothing but tiny values takes a hundred times its length
/// otherwise.
#[derive(Deserialize)]
struct Page {
    theirs: Option<Vec<Lock>>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Lock {
    path: String,
    owner: Option<Owner>,
}

#[derive(Deserialize)]
struct Owner {
    name: Option<String>,
}

/// The locks of others on this page, and where the next one begins. None: this is no list of locks.
fn read(text: &[u8]) -> Option<(Locked, Option<String>)> {
    // (a list of values would do for a struct as well)
    let page: Page = text.trim_ascii_start().starts_with(b"{").then(|| serde_json::from_slice(text).ok())??;
    let who = |owner: Option<Owner>| who_is(&owner.and_then(|owner| owner.name).unwrap_or_default());
    let locked = page.theirs.into_iter().flatten().map(|lock| (lock.path, who(lock.owner))).collect();
    Some((locked, page.next_cursor.filter(|next| !next.is_empty())))
}

/// The path as it can stand in a sentence. (It is compared as the server sent it.)
fn shown(path: &str) -> String {
    crate::network_ssh_program::showable(path).replace(['\n', '\t'], " ")
}

/// The name as it can stand in a sentence.
fn who_is(name: &str) -> String {
    let shown = batch::cleaned(name);
    match shown.char_indices().nth(LONGEST_NAME) {
        Some((at, _)) => format!("{}…", &shown[..at]),
        None => shown,
    }
}

/// Whether one of `paths` has the attribute `lockable`, by the `.gitattributes` of the commit `tip`: without that word in them
/// the repository locks no files, whatever the person's own files say. What can't be read counts as a yes.
pub(crate) fn any_lockable(git: &Git, repo: &Repository, tip: Oid, paths: &BTreeSet<String>) -> bool {
    let Ok(tree) = repo.find_commit(tip).and_then(|commit| commit.tree()) else { return false };
    let mut folders = BTreeSet::from([""]);
    for path in paths {
        folders.extend(path.match_indices('/').map(|(at, _)| &path[..at]));
    }
    let names_it = |folder: &&str| {
        let Ok(entry) = tree.get_path(&Path::new(folder).join(".gitattributes")) else { return false };
        let blob = repo.find_blob(entry.id());
        blob.is_ok_and(|blob| blob.content().windows(LOCKABLE.len()).any(|word| word == LOCKABLE.as_bytes()))
    };
    if !folders.iter().any(names_it) {
        return false;
    }
    let Ok(rules) = FilterCheck::new(git, repo, "push", ReadOrder::IndexThenFile) else { return true };
    let of_tip = TreeRules::of_tree(repo, &tree);
    paths.iter().any(|path| rules.resolve(path, &of_tip).map_or(true, |found| found.get(LOCKABLE) == Setting::Set))
}

/// Which files the `commits` add or change: those of `locked`, or with None all, and then also what a merge has from another
/// parent than its first. One that a commit only deletes, or that only got another mode, is none of them, as with git-lfs. A
/// merge changes what is in none of its parents.
pub(crate) fn changed_by(
    repo: &Repository,
    commits: &[Oid],
    locked: Option<&BTreeMap<String, String>>,
    cancel: &Cancel,
) -> std::result::Result<HashSet<String>, git2::Error> {
    let mut changed = HashSet::new();
    for id in commits {
        if cancel.is_cancelled() {
            break; // (the caller asks)
        }
        let commit = repo.find_commit(*id)?;
        let tree = commit.tree()?;
        // (the parent of a shallow clone's last commit is not there)
        let parents: Vec<git2::Tree<'_>> = commit.parents().filter_map(|parent| parent.tree().ok()).collect();
        let diff = repo.diff_tree_to_tree(parents.first(), Some(&tree), None)?;
        for delta in diff.deltas() {
            let new = delta.new_file();
            let Some(path) = new.path_bytes().and_then(|path| std::str::from_utf8(path).ok()) else { continue };
            let is_content =
                !new.id().is_zero() && new.id() != delta.old_file().id() && new.mode() != git2::FileMode::Commit;
            if !is_content || locked.is_some_and(|locked| !locked.contains_key(path)) {
                continue;
            }
            let has_it = |tree: &git2::Tree<'_>| {
                tree.get_path(std::path::Path::new(path)).is_ok_and(|entry| entry.id() == new.id())
            };
            if locked.is_none() || !parents.iter().any(has_it) {
                changed.insert(path.to_string());
            }
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_of_locks_is_read_whole_or_not_at_all() {
        let of =
            |text: &str| read(text.as_bytes()).map(|(locked, next)| (locked.into_iter().collect::<Vec<_>>(), next));
        let one = |path: &str, who: &str| vec![(path.to_string(), who.to_string())];
        assert_eq!(of("{}"), Some((vec![], None)));
        assert_eq!(of(r#"{"ours":[{"path":"a"}],"theirs":null,"next_cursor":""}"#), Some((vec![], None)));
        assert_eq!(
            of(r#"{"theirs":[{"path":"a b"}],"next_cursor":"7"}"#),
            Some((one("a b", ""), Some("7".to_string())))
        );
        let named =
            |name: &str| of(&json!({"theirs": [{"path": "a", "owner": {"name": name}}]}).to_string()).unwrap().0;
        assert_eq!(named("Ann\n\u{1b}[31m\u{202e} B"), one("a", "Ann B"));
        assert_eq!(named(&"é".repeat(200)), one("a", &format!("{}…", "é".repeat(LONGEST_NAME))));
        // (what else is there has no say, whatever it is)
        let more = r#"{"x":[{},[1,{"path":2}]],"theirs":[{"id":7,"path":"a","owner":null,"locked_at":[]}],"ours":3}"#;
        assert_eq!(of(more), Some((one("a", ""), None)));
        assert_eq!(of(r#"{"theirs":[{"path":"a","owner":{"id":1}}],"next_cursor":null}"#), Some((one("a", ""), None)));
        let without = r#"{"theirs":[{"path":"a","owner":{"name":null}}]}"#;
        assert_eq!(of(without), Some((one("a", ""), None)));
        for bad in
            ["[null,null]", r#"{"theirs":[{"path":"a","owner":7}]}"#, r#"{"theirs":[{"path":1}]}"#, r#"{"theirs":[]"#]
        {
            assert_eq!(of(bad), None, "{bad}");
        }
        for bad in ["", "hello", "[]", r#"{"theirs":{}}"#, r#"{"theirs":[{}]}"#, r#"{"theirs":[],"next_cursor":7}"#] {
            assert_eq!(of(bad), None, "{bad}");
        }
    }
}
