//! Reads for a branch move that the guard in `worktree_guard` builds on: the files two trees differ in, the staged
//! changes a move would replace (Git refuses: "would be overwritten"), and the submodule folders a move would remove
//! (Git leaves them in place). Every function here only reads; a refusal changes nothing.

use crate::object_id::Format;
use crate::process::{git_error, unsupported_error};
use anyhow::Result;
use git2::{Index, Oid, Repository, Tree};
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
pub(super) type Leaf = Option<(Oid, u32)>;

/// The files, links and submodules that differ between two trees, by their paths, which are sorted. A folder that has
/// the same id on both sides is not opened, so the time follows what differs and not how large the repository is
/// (libgit2's comparison opens every folder: 85 ms for one changed file among 100,000).
pub(super) fn differences(
    repo: &Repository,
    from: Option<&Tree<'_>>,
    to: &Tree<'_>,
) -> std::result::Result<Vec<(Vec<u8>, Leaf, Leaf)>, git2::Error> {
    if from.is_some_and(|from| from.id() == to.id()) {
        return Ok(Vec::new());
    }
    let odb = repo.odb()?;
    let mut files: Vec<(Vec<u8>, Leaf, Leaf)> = Vec::new();
    // the folders that differ, with what each side has there; a list, so that no depth of folders is too much
    // (only their ids wait there: of a whole repository a level can have very many folders)
    let mut open: Vec<(Vec<u8>, Option<Oid>, Option<Oid>)> = vec![(Vec::new(), from.map(Tree::id), Some(to.id()))];
    while let Some((folder, old, new)) = open.pop() {
        let mut take = |path: Vec<u8>, is_folder: bool, old: Leaf, new: Leaf| {
            if old == new {
                return;
            }
            if is_folder {
                let id = |leaf: Leaf| leaf.map(|(id, _)| id);
                open.push(([path.as_slice(), b"/"].concat(), id(old), id(new)));
            } else {
                files.push((path, old, new));
            }
        };
        // (a file on one side and a link on the other are one change with both sides; a file and a folder are two)
        let (old, new) = both_sides(repo, &odb, &folder, old, new)?;
        let (mut old, mut new) = (old.into_iter().peekable(), new.into_iter().peekable());
        loop {
            let order = match (old.peek(), new.peek()) {
                (Some(old), Some(new)) => old.0.cmp(&new.0),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => break,
            };
            let left = if order.is_le() { old.next() } else { None };
            let right = if order.is_ge() { new.next() } else { None };
            let leaf = |side: &Option<Named>| side.as_ref().map(|(_, id, mode)| (*id, *mode));
            let (was, is) = (leaf(&left), leaf(&right));
            if let Some(((is_folder, path), ..)) = left.or(right) {
                take(path, is_folder, was, is);
            }
        }
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// [`side`] of both, without the entries that they have alike. Those are most of them, and they are passed over in the
/// bytes of the trees, before a path is made. A tree that is not as Git writes it (an odd mode, another order, a name that
/// is there twice, damaged) is left to [`side`], whose answer counts for it.
fn both_sides(
    repo: &Repository,
    odb: &git2::Odb<'_>,
    folder: &[u8],
    old: Option<Oid>,
    new: Option<Oid>,
) -> std::result::Result<(Vec<Named>, Vec<Named>), git2::Error> {
    if let (Some(old), Some(new)) = (old, new) {
        let ids = Format::of_id(old);
        let (old, new) = (odb.read(old)?, odb.read(new)?);
        if old.kind() == git2::ObjectType::Tree
            && new.kind() == git2::ObjectType::Tree
            && let (Some(old), Some(new)) = (raw_entries(old.data(), ids), raw_entries(new.data(), ids))
        {
            return unlike(folder, ids, &old, &new);
        }
    }
    Ok((side(repo, folder, old)?, side(repo, folder, new)?))
}

/// An entry in the bytes of a tree.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Raw<'t> {
    mode: u32,
    name: &'t [u8],
    id: &'t [u8],
}

impl Raw<'_> {
    /// The order of a tree: a folder's name counts with a slash behind it.
    fn order(&self, other: &Raw<'_>) -> std::cmp::Ordering {
        let end = |raw: &Raw<'_>| (raw.mode == FOLDER).then_some(b'/');
        let shared = self.name.len().min(other.name.len());
        self.name[..shared].cmp(&other.name[..shared]).then_with(|| {
            let rest = |raw: &Raw<'_>| raw.name.get(shared).copied().or(end(raw));
            rest(self).cmp(&rest(other)).then(self.name.len().cmp(&other.name.len()))
        })
    }
}

/// The entries of a tree whose modes, names and order are as Git writes them; None for every other one.
fn raw_entries(mut data: &[u8], ids: Format) -> Option<Vec<Raw<'_>>> {
    let length = ids.raw_len();
    let mut found: Vec<Raw<'_>> = Vec::with_capacity(data.len() / (length + 16));
    while !data.is_empty() {
        let space = data.iter().take(7).position(|byte| *byte == b' ')?;
        let mode = match &data[..space] {
            b"100644" | b"100664" => 0o100644,
            b"100755" => 0o100755,
            b"120000" => 0o120000,
            b"40000" => FOLDER,
            b"160000" => GITLINK,
            _ => return None,
        };
        data = &data[space + 1..];
        let end = data.iter().position(|byte| *byte == 0)?;
        let (name, rest) = (&data[..end], &data[end + 1..]);
        if name.is_empty() || name.contains(&b'/') || rest.len() < length {
            return None;
        }
        let entry = Raw { mode, name, id: &rest[..length] };
        if found.last().is_some_and(|last| last.order(&entry).is_ge()) {
            return None;
        }
        found.push(entry);
        data = &rest[length..];
    }
    // (a file and a folder of one name do not stand side by side: `a`, `a.b`, `a/`)
    let mut names: Vec<&[u8]> = found.iter().filter(|raw| raw.mode == FOLDER).map(|raw| raw.name).collect();
    names.sort_unstable();
    let twice =
        !names.is_empty() && found.iter().any(|raw| raw.mode != FOLDER && names.binary_search(&raw.name).is_ok());
    (!twice).then_some(found)
}

/// What only one of two trees has, or both but not alike, in the order that [`side`] gives.
fn unlike(
    folder: &[u8],
    ids: Format,
    old: &[Raw<'_>],
    new: &[Raw<'_>],
) -> std::result::Result<(Vec<Named>, Vec<Named>), git2::Error> {
    let named = |raw: &Raw<'_>| -> std::result::Result<Named, git2::Error> {
        Ok(((raw.mode == FOLDER, [folder, raw.name].concat()), ids.id_of(raw.id)?, raw.mode))
    };
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let (mut at, mut there) = (0, 0);
    while at < old.len() || there < new.len() {
        let order = match (old.get(at), new.get(there)) {
            (Some(old), Some(new)) if old == new => {
                (at, there) = (at + 1, there + 1);
                continue;
            }
            (Some(old), Some(new)) => old.order(new),
            (Some(_), None) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Greater,
        };
        if order.is_le() {
            left.push(named(&old[at])?);
            at += 1;
        }
        if order.is_ge() {
            right.push(named(&new[there])?);
            there += 1;
        }
    }
    left.sort_by(|a, b| a.0.cmp(&b.0));
    right.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((left, right))
}

/// Whether it is a folder, and its path; what is there.
type Named = ((bool, Vec<u8>), Oid, u32);

/// What the tree `id` (none: nothing) has, with the paths below `folder`: the files, then the folders, each by name.
fn side(repo: &Repository, folder: &[u8], id: Option<Oid>) -> std::result::Result<Vec<Named>, git2::Error> {
    let Some(id) = id else { return Ok(Vec::new()) };
    let tree = repo.find_tree(id)?;
    let mut found: Vec<Named> = Vec::with_capacity(tree.len());
    for entry in tree.iter() {
        // (an early Git wrote the mode 100664 into trees; it is an ordinary file, in the index too)
        let mode = match entry.filemode() as u32 {
            0o100664 => 0o100644,
            mode => mode,
        };
        found.push(((mode == FOLDER, [folder, entry.name_bytes()].concat()), entry.id(), mode));
    }
    // (of a name that is there twice, in a damaged tree, the last counts)
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found.dedup_by(|later, kept| {
        let twice = later.0 == kept.0;
        if twice {
            std::mem::swap(later, kept);
        }
        twice
    });
    Ok(found)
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

/// A submodule whose folder holds something is left where it is when the target does not have it, as Git leaves it (the
/// writer does that and says so). Refused: a file or a folder of files that takes its place, for which Git deletes the
/// submodule with ignored files, uncommitted work and commits that are nowhere else; something else than a folder at that
/// path; and with `gone` every such submodule, because the folder around it goes as well. `gone` says why, in the caller's
/// words (`Wording::submodule_gone`).
pub fn refuse_submodule_removal(workdir: &Path, operation: &str, gone: Option<&str>, changes: &[Change]) -> Result<()> {
    let is_submodule = |leaf: Leaf| leaf.is_some_and(|(_, mode)| mode == GITLINK);
    let (mut held, mut replaced) = (Vec::new(), Vec::new());
    for change in changes.iter().filter(|change| is_submodule(change.old) && !is_submodule(change.new)) {
        let folder = workdir.join(&change.path);
        let has_content = match std::fs::read_dir(&folder) {
            Ok(mut entries) => entries.next().is_some(),
            Err(_) => std::fs::symlink_metadata(&folder).is_ok(),
        };
        if !has_content {
            continue;
        }
        let below = format!("{}/", change.path);
        let is_taken =
            change.new.is_some() || changes.iter().any(|other| other.new.is_some() && other.path.starts_with(&below));
        if is_taken {
            replaced.push(change.path.as_str());
        } else if gone.is_some() || !std::fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir()) {
            held.push(change.path.as_str());
        }
    }
    let reason = match (replaced.is_empty(), held.is_empty()) {
        (true, true) => return Ok(()),
        (false, _) => format!(
            "this would put files where the submodule {} is, and its folder is not empty, so what is in it would be \
             deleted. Move the folder away and try again. Nothing was changed",
            replaced.join(", ")
        ),
        (true, false) => match gone {
            Some(gone) => {
                format!(
                    "the folder of the submodule {} {gone}, and it holds files. Nothing was changed",
                    held.join(", ")
                )
            }
            None => format!(
                "something else is in the place of the folder of the submodule {}. Nothing was changed",
                held.join(", ")
            ),
        },
    };
    Err(unsupported_error(operation, reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::{Delta, RepositoryInitOptions};
    use std::collections::BTreeMap;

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

    /// Trees that Git does not write (another order, a name twice, old modes) and damaged ones have the answer, or the
    /// refusal, that libgit2's reading of both gives.
    #[test]
    fn odd_trees_differ_as_libgit2_reads_them() {
        for format in [Format::Sha1, Format::Sha256] {
            let (folder, repo) = repository(&format!("odd-{}", format.raw_len()), format);
            let blobs = [repo.blob(b"one").unwrap(), repo.blob(b"two").unwrap()];
            let mut numbers = Numbers(77);
            let entry = |numbers: &mut Numbers, bytes: &mut Vec<u8>| {
                let modes = ["100644", "100644", "100755", "120000", "40000", "160000", "100664", "100600", "040000"];
                let name = ["a", "a-b", "a.b", "a0", "b"][numbers.below(5)];
                bytes.extend(format!("{} {name}\0", modes[numbers.below(modes.len())]).bytes());
                bytes.extend(blobs[numbers.below(2)].as_bytes());
            };
            let (mut refused, mut fast, mut slow) = (0, 0, 0);
            for round in 0..3000 {
                let trees = [0, 1].map(|_| {
                    let mut bytes = Vec::new();
                    for _ in 0..numbers.below(5) {
                        entry(&mut numbers, &mut bytes);
                    }
                    if numbers.below(12) == 0 {
                        bytes.truncate(numbers.below(bytes.len() + 1));
                    }
                    repo.odb().unwrap().write(git2::ObjectType::Tree, &bytes).unwrap()
                });
                let odb = repo.odb().unwrap();
                match trees.map(|id| raw_entries(odb.read(id).unwrap().data(), format).is_some()) {
                    [true, true] => fast += 1,
                    _ => slow += 1,
                }
                let ours = both_sides(&repo, &odb, b"in/", Some(trees[0]), Some(trees[1]));
                let whole =
                    side(&repo, b"in/", Some(trees[0])).and_then(|old| Ok((old, side(&repo, b"in/", Some(trees[1]))?)));
                match (ours, whole) {
                    (Ok(ours), Ok(whole)) => {
                        // (what both have alike is no difference, and may be left out)
                        let only = |one: &[Named], other: &[Named]| -> Vec<Named> {
                            one.iter().filter(|entry| !other.contains(entry)).cloned().collect()
                        };
                        assert_eq!(only(&ours.0, &ours.1), only(&whole.0, &whole.1), "{format:?}, round {round}");
                        assert_eq!(only(&ours.1, &ours.0), only(&whole.1, &whole.0), "{format:?}, round {round}");
                    }
                    (Err(ours), Err(whole)) => {
                        assert_eq!(ours.message(), whole.message());
                        refused += 1;
                    }
                    (ours, whole) => panic!("{format:?}, round {round}: {ours:?}, {whole:?}"),
                }
            }
            assert!(refused > 100 && fast > 300 && slow > 300, "{refused} {fast} {slow}");
            // a tree that is not there, and a file in its place
            let none = Oid::from_bytes(&vec![7; format.raw_len()]).unwrap();
            let tree = repo.odb().unwrap().write(git2::ObjectType::Tree, b"").unwrap();
            for other in [none, blobs[0]] {
                let odb = repo.odb().unwrap();
                let ours = both_sides(&repo, &odb, b"", Some(tree), Some(other)).unwrap_err();
                assert_eq!(ours.code(), repo.find_tree(other).unwrap_err().code());
            }
            drop(repo);
            let _ = std::fs::remove_dir_all(&folder);
        }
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
