//! Reads for a branch move that the guard in `worktree_guard` builds on: the files two trees differ in, the staged
//! changes a move would replace (Git refuses: "would be overwritten"), and the submodule folders a move would remove
//! (Git leaves them in place). Every function here only reads; a refusal changes nothing.

use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{Index, Oid, Repository, Tree};
use std::collections::BTreeMap;
use std::path::Path;

const GITLINK: u32 = 0o160000;
const FOLDER: u32 = 0o040000;

/// One path the move from one tree to another changes, with what each side has (id and mode; `None` when absent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub old: Option<(Oid, u32)>,
    pub new: Option<(Oid, u32)>,
}

/// The files that differ between `from` (None: nothing) and `to`, for a branch switch.
pub fn changes(repo: &Repository, from: Option<&Tree<'_>>, to: &Tree<'_>) -> Result<Vec<Change>> {
    changes_for(repo, from, to, "switch branches")
}

/// [`changes`] for another operation: `operation` names it in the refusal for a path that is not text ("pull").
pub fn changes_for(repo: &Repository, from: Option<&Tree<'_>>, to: &Tree<'_>, operation: &str) -> Result<Vec<Change>> {
    let mut out = Vec::new();
    for (path, old, new) in differences(repo, from, to).map_err(|e| super::fatal(&e))? {
        // a path that is not text is refused, never skipped: its working file and index entry would not be looked at
        let Ok(path) = String::from_utf8(path) else {
            return Err(unsupported_error(
                operation,
                "a path that is not valid UTF-8 text is in the way; this engine cannot look after such files; nothing was changed"
                    .to_string(),
            ));
        };
        out.push(Change { path, old, new });
    }
    Ok(out)
}

/// What a tree has at a name: the id and the mode, as the index writes it.
type Leaf = Option<(Oid, u32)>;

/// The files, links and submodules that differ between two trees, by their paths, which are sorted. A folder that has
/// the same id on both sides is not opened, so the time follows what differs and not how large the repository is
/// (libgit2's comparison opens every folder: 85 ms for one changed file among 100,000).
fn differences(
    repo: &Repository,
    from: Option<&Tree<'_>>,
    to: &Tree<'_>,
) -> std::result::Result<Vec<(Vec<u8>, Leaf, Leaf)>, git2::Error> {
    if from.is_some_and(|from| from.id() == to.id()) {
        return Ok(Vec::new());
    }
    // by path, so that a file on one side and a link on the other are one change with both sides
    let mut files: BTreeMap<Vec<u8>, (Leaf, Leaf)> = BTreeMap::new();
    // the folders that differ, with what each side has there; a list, so that no depth of folders is too much
    // (only their ids wait there: of a whole repository a level can have very many folders)
    let mut open: Vec<(Vec<u8>, Option<Oid>, Option<Oid>)> = vec![(Vec::new(), from.map(Tree::id), Some(to.id()))];
    while let Some((folder, old, new)) = open.pop() {
        let tree = |id: Option<Oid>| id.map(|id| repo.find_tree(id)).transpose();
        let (old, new) = (tree(old)?, tree(new)?);
        let mut folders: BTreeMap<Vec<u8>, (Option<Oid>, Option<Oid>)> = BTreeMap::new();
        let mut leaves: BTreeMap<Vec<u8>, (Leaf, Leaf)> = BTreeMap::new();
        for (tree, is_new) in [(&old, false), (&new, true)] {
            for entry in tree.iter().flat_map(|tree| tree.iter()) {
                let name = entry.name_bytes().to_vec();
                // (an early Git wrote the mode 100664 into trees; it is an ordinary file, in the index too)
                let mode = match entry.filemode() as u32 {
                    0o100664 => 0o100644,
                    mode => mode,
                };
                if mode == FOLDER {
                    let sides = folders.entry(name).or_default();
                    *if is_new { &mut sides.1 } else { &mut sides.0 } = Some(entry.id());
                } else {
                    let sides = leaves.entry(name).or_default();
                    *if is_new { &mut sides.1 } else { &mut sides.0 } = Some((entry.id(), mode));
                }
            }
        }
        let path_of = |name: &[u8]| [folder.as_slice(), name].concat();
        for (name, sides) in leaves {
            if sides.0 != sides.1 {
                files.insert(path_of(&name), sides);
            }
        }
        for (name, (old, new)) in folders {
            if old != new {
                let mut path = path_of(&name);
                path.push(b'/');
                open.push((path, old, new));
            }
        }
    }
    Ok(files.into_iter().map(|(path, (old, new))| (path, old, new)).collect())
}

/// Git's wording for a move that would lose local changes: `verb` is "checkout" for a switch, `advice` the last line.
pub fn would_be_overwritten_with(paths: &[String], verb: &str, advice: &str) -> anyhow::Error {
    let mut list = String::new();
    for path in paths {
        list.push_str(&format!("\t{path}\n"));
    }
    git_error(
        format!(
            "error: Your local changes to the following files would be overwritten by {verb}:\n{list}{advice}\nAborting"
        ),
        1,
    )
}

/// Git's wording when staged files and files changed in the working folder both stand in the way: one list for each
/// kind, each with its verb and advice (Git prints the staged ones first), under one "Aborting". Empty lists are left
/// out; with one kind it is [`would_be_overwritten_with`].
pub fn would_be_overwritten_lists(lists: &[&[String]], verb: &str, advice: &str) -> anyhow::Error {
    let mut text = String::new();
    for paths in lists.iter().filter(|paths| !paths.is_empty()) {
        text.push_str(&format!("error: Your local changes to the following files would be overwritten by {verb}:\n"));
        for path in *paths {
            text.push_str(&format!("\t{path}\n"));
        }
        text.push_str(&format!("{advice}\n"));
    }
    text.push_str("Aborting");
    git_error(text, 1)
}

/// The stage-0 entry of exactly this path. With `core.ignorecase` libgit2's `get_path` finds `K.log` when the index
/// holds `k.log`, which is another path to Git's checkout (a capitals-only rename is a removal and an addition); a
/// different spelling found is looked for again among all entries, which only happens for such names.
pub fn exact_entry(index: &Index, path: &str) -> Option<git2::IndexEntry> {
    let found = index.get_path(Path::new(path), 0)?;
    if found.path == path.as_bytes() {
        return Some(found);
    }
    index.iter().find(|entry| (entry.flags >> 12) & 3 == 0 && entry.path == path.as_bytes())
}

/// Git's wording for a switch that would lose local changes.
pub fn would_be_overwritten(paths: &[String]) -> anyhow::Error {
    would_be_overwritten_with(paths, "checkout", "Please commit your changes or stash them before you switch branches.")
}

/// Git refuses a switch while the index has unmerged entries.
pub fn refuse_unmerged(index: &Index) -> Result<()> {
    if index.has_conflicts() {
        return Err(git_error("error: you need to resolve your current index first", 1));
    }
    Ok(())
}

/// Staged changes the switch would replace: for every path the move changes, the index must hold what the branch
/// being left has (a clean path) or what the branch being entered has (already staged the same way). Anything else is
/// a staged change the checkout would overwrite, whatever the working file looks like.
pub fn refuse_staged_changes(index: &Index, changes: &[Change]) -> Result<()> {
    let found = staged_conflicts(index, changes);
    if found.is_empty() { Ok(()) } else { Err(would_be_overwritten(&found)) }
}

/// The paths of `changes` whose index entry is neither what the move leaves nor what it brings: staged changes the move
/// would overwrite. The caller words the refusal: Git lists them apart from the files changed in the working folder
/// (see [`would_be_overwritten_lists`]), under the operation's own verb.
pub fn staged_conflicts(index: &Index, changes: &[Change]) -> Vec<String> {
    let mut found = Vec::new();
    for change in changes {
        let staged = exact_entry(index, &change.path).map(|entry| (entry.id, entry.mode));
        if staged == change.old || staged == change.new {
            continue;
        }
        found.push(change.path.clone());
    }
    found
}

/// A submodule folder the branch being entered does not have: libgit2 removes the folder with its files, ignored
/// files and uncommitted work; Git keeps it. Refused while the folder holds anything. `gone` says why the folder is
/// going, in the caller's words (`Wording::submodule_gone`).
pub fn refuse_submodule_removal(workdir: &Path, operation: &str, gone: &str, changes: &[Change]) -> Result<()> {
    let mut held = Vec::new();
    for change in changes {
        let leaves = matches!(change.old, Some((_, mode)) if mode == GITLINK)
            && !matches!(change.new, Some((_, mode)) if mode == GITLINK);
        if !leaves {
            continue;
        }
        let folder = workdir.join(&change.path);
        let has_content = match std::fs::read_dir(&folder) {
            Ok(mut entries) => entries.next().is_some(),
            Err(_) => std::fs::symlink_metadata(&folder).is_ok(),
        };
        if has_content {
            held.push(change.path.clone());
        }
    }
    if held.is_empty() {
        return Ok(());
    }
    Err(unsupported_error(
        operation,
        format!(
            "the folder of the submodule {} {gone}, and it holds files; Git \
             leaves such a folder in place, and this engine would remove it with everything in it. Nothing was changed",
            held.join(", ")
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object_id::Format;
    use git2::{Delta, RepositoryInitOptions};

    /// The same question put to libgit2: its deltas, with the two of a change of kind as one change.
    fn by_libgit2(repo: &Repository, from: Option<&Tree<'_>>, to: &Tree<'_>) -> Vec<Change> {
        let diff = repo.diff_tree_to_tree(from, Some(to), None).unwrap();
        let side = |file: git2::DiffFile<'_>| Some((file.id(), i32::from(file.mode()) as u32));
        let mut found: BTreeMap<String, (Leaf, Leaf)> = BTreeMap::new();
        for delta in diff.deltas() {
            let path = delta.new_file().path().or(delta.old_file().path()).unwrap().to_str().unwrap().to_string();
            let sides = found.entry(path).or_default();
            if delta.status() != Delta::Added {
                sides.0 = side(delta.old_file());
            }
            if delta.status() != Delta::Deleted {
                sides.1 = side(delta.new_file());
            }
        }
        found.into_iter().map(|(path, (old, new))| Change { path, old, new }).collect()
    }

    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, end: usize) -> usize {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % end
        }
    }

    /// A tree of names that sort differently as a file and as a folder, each a file, a program, a link, a submodule, a
    /// folder or absent.
    fn generated(repo: &Repository, numbers: &mut Numbers, blobs: &[Oid], depth: usize) -> Oid {
        let mut builder = repo.treebuilder(None).unwrap();
        for name in ["a", "a-b", "a.b", "a0", "b"] {
            let blob = blobs[numbers.below(blobs.len())];
            let (id, mode) = match numbers.below(9) {
                0 | 1 => (blob, 0o100644),
                2 => (blob, 0o100755),
                3 => (blob, 0o120000),
                4 => (blob, GITLINK),
                5..=7 if depth > 0 => (generated(repo, numbers, blobs, depth - 1), FOLDER),
                _ => continue,
            };
            builder.insert(name, id, mode as i32).unwrap();
        }
        builder.write().unwrap()
    }

    fn repository(name: &str, format: Format) -> (std::path::PathBuf, Repository) {
        let folder = std::env::temp_dir().join(format!("sgd-tree-changes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut options = RepositoryInitOptions::new();
        options.object_format(format.to_git2());
        let repo = Repository::init_opts(&folder, &options).unwrap();
        (folder, repo)
    }

    #[test]
    fn two_generated_trees_differ_in_what_libgit2_finds() {
        for (format, rounds) in [(Format::Sha1, 1500), (Format::Sha256, 150)] {
            let (folder, repo) = repository(&format!("{rounds}"), format);
            let blobs = [repo.blob(b"one").unwrap(), repo.blob(b"two").unwrap()];
            let mut numbers = Numbers(rounds);
            let (mut changed, mut kinds) = (0, 0);
            let mut before = repo.find_tree(generated(&repo, &mut numbers, &blobs, 2)).unwrap();
            for round in 0..rounds {
                let after = repo.find_tree(generated(&repo, &mut numbers, &blobs, 2)).unwrap();
                let from = (round % 10 != 0).then_some(&before);
                let ours = changes(&repo, from, &after).unwrap();
                assert_eq!(ours, by_libgit2(&repo, from, &after), "round {round}");
                changed += ours.len();
                kinds += ours.iter().filter(|c| matches!((c.old, c.new), (Some(a), Some(b)) if a.1 != b.1)).count();
                before = after;
            }
            assert!(changed > 1000 && kinds > 50, "{changed} changes, {kinds} of kind");
            drop(before);
            drop(repo);
            std::fs::remove_dir_all(&folder).unwrap();
        }
    }

    /// The object of a folder that differs is missing, on either side and further down: the refusal names it.
    #[test]
    fn a_missing_folder_is_named() {
        let (folder, repo) = repository("missing", Format::Sha1);
        let blobs = [repo.blob(b"one").unwrap(), repo.blob(b"two").unwrap()];
        let tree = |name: &str, id: Oid, mode: u32| {
            let mut builder = repo.treebuilder(None).unwrap();
            builder.insert(name, id, mode as i32).unwrap();
            builder.write().unwrap()
        };
        let inner = blobs.map(|blob| tree("f", blob, 0o100644));
        let tops = inner.map(|inner| tree("a", tree("b", inner, FOLDER), FOLDER));
        for missing in inner {
            let name = missing.to_string();
            let object = folder.join(".git/objects").join(&name[..2]).join(&name[2..]);
            let bytes = std::fs::read(&object).unwrap();
            std::fs::remove_file(&object).unwrap();
            // (a new handle: the first one may still hold the folder in memory)
            let repo = Repository::open(&folder).unwrap();
            let [from, to] = tops.map(|top| repo.find_tree(top).unwrap());
            let error = changes(&repo, Some(&from), &to).expect_err("a missing folder").to_string();
            assert!(error.contains(&name), "{error}");
            std::fs::write(&object, bytes).unwrap();
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The folder's own object is not there: opening it would fail.
    #[test]
    fn a_folder_that_is_the_same_on_both_sides_is_not_opened() {
        let (folder, repo) = repository("same", Format::Sha1);
        let (one, two) = (repo.blob(b"one").unwrap(), repo.blob(b"two").unwrap());
        let mut inside = repo.treebuilder(None).unwrap();
        inside.insert("f", one, 0o100644).unwrap();
        let same = inside.write().unwrap();
        let tree = |blob: Oid| {
            let mut top = repo.treebuilder(None).unwrap();
            top.insert("changed", blob, 0o100644).unwrap();
            top.insert("same", same, FOLDER as i32).unwrap();
            top.write().unwrap()
        };
        let (old, new) = (tree(one), tree(two));
        let name = same.to_string();
        std::fs::remove_file(folder.join(".git/objects").join(&name[..2]).join(&name[2..])).unwrap();
        // (a new handle: the first one may still hold the folder in memory)
        let repo = Repository::open(&folder).unwrap();
        assert!(repo.odb().unwrap().read(same).is_err());
        let found = changes(&repo, Some(&repo.find_tree(old).unwrap()), &repo.find_tree(new).unwrap()).unwrap();
        let expected = Change { path: "changed".to_string(), old: Some((one, 0o100644)), new: Some((two, 0o100644)) };
        assert_eq!(found, [expected]);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
