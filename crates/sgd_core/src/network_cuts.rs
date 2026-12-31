//! A fetch from a folder whose history is cut off (`shallow`). A reference that leads to such an end which is not here would
//! make this repository a shallow one, so it is left out and stays as it was; the others come. Only a clone begins where its
//! source does. What Git does with every kind of rule: `a_fetch_from_a_cut_off_folder_brings_the_rest` in
//! `tests/native_shallow.rs`.
//!
//! `transports/local.c` refuses such a transfer as a whole (patch 88 in `third_party/libgit2-sys/README.md`), so what is left out
//! has to be known before anything is asked for.

use crate::cancel::Cancel;
use crate::network_refs::RemoteRef;
use crate::object_id::Format;
use anyhow::Result;
use git2::{Oid, Repository};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The commits at which the history of the repository in `folder` is cut off.
pub(crate) fn ends_of(folder: &Path) -> HashSet<Oid> {
    let Ok(repo) = Repository::open_source(folder) else { return HashSet::new() };
    let (Ok(text), Ok(ids)) = (std::fs::read(repo.commondir().join("shallow")), Format::of(&repo)) else {
        return HashSet::new();
    };
    let id = |line: &[u8]| ids.parse(std::str::from_utf8(line.trim_ascii()).ok()?).ok();
    text.split(|byte| *byte == b'\n').filter_map(id).collect()
}

/// The names in `heads`, the references of the repository in `folder`, that lead to one of its `ends` before they lead to
/// something that the references of `here` reach.
pub(crate) fn behind_an_end(
    folder: &Path,
    ends: &HashSet<Oid>,
    heads: &[RemoteRef],
    here: &Repository,
    cancel: &Cancel,
) -> Result<HashSet<String>> {
    let Ok(there) = Repository::open_source(folder) else { return Ok(HashSet::new()) };
    let commit_of = |repo: &Repository, id: Oid| Some(repo.find_object(id, None).ok()?.peel_to_commit().ok()?.id());

    let mut has: HashSet<Oid> = HashSet::new();
    let mut todo: Vec<Oid> = Vec::new();
    for (_, id) in crate::ref_store::as_far_as_readable(here, "refs/").unwrap_or_default() {
        todo.extend(id.and_then(|id| commit_of(here, id)));
    }
    while let Some(id) = todo.pop() {
        if has.insert(id) {
            cancel.check()?;
            // (a damaged history is not the fetch's to judge)
            todo.extend(here.find_commit(id).iter().flat_map(|commit| commit.parent_ids().collect::<Vec<_>>()));
        }
    }

    // each commit that would come, with those it is a parent of
    let tips: Vec<(&str, Oid)> =
        heads.iter().filter_map(|head| Some((head.name.as_str(), commit_of(&there, head.oid)?))).collect();
    let mut children: HashMap<Oid, Vec<Oid>> = HashMap::new();
    let mut seen: HashSet<Oid> = HashSet::new();
    todo.extend(tips.iter().map(|(_, id)| *id));
    while let Some(id) = todo.pop() {
        if has.contains(&id) || !seen.insert(id) {
            continue;
        }
        cancel.check()?;
        if ends.contains(&id) {
            continue;
        }
        for parent in there.find_commit(id).iter().flat_map(|commit| commit.parent_ids().collect::<Vec<_>>()) {
            children.entry(parent).or_default().push(id);
            todo.push(parent);
        }
    }

    // and from the ends back to the tips
    let mut behind: HashSet<Oid> = HashSet::new();
    todo.extend(ends.iter().filter(|end| seen.contains(end)));
    while let Some(id) = todo.pop() {
        if behind.insert(id) {
            todo.extend(children.get(&id).into_iter().flatten());
        }
    }
    let behind: HashSet<String> =
        tips.into_iter().filter(|(_, id)| behind.contains(id)).map(|(name, _)| name.to_string()).collect();
    // (a branch that is not known here could reach what one of them needs)
    if !behind.is_empty()
        && let Some(why) = crate::ref_store::why_not_all(here.commondir())
    {
        return Err(crate::errors::git_error(format!("fatal: {why}. Nothing was fetched."), 128));
    }
    Ok(behind)
}
