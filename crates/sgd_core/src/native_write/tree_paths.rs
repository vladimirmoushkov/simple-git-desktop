//! Many paths of one tree. `git2::Tree::get_path` reads the tree of each folder above a path again for every path, and
//! libgit2 does not keep a great one: 1,000 files of a folder with 100,000 names are 1,000 readings of all these names.

use super::kept_trees::{FOLDER, Folder, Trees};
use git2::{Error, Oid, Repository, Tree};

/// A tree whose folders above the path that was asked for last stay open, also while a folder above them is asked for.
/// Paths near each other, as in a sorted list, cost one reading of each folder.
pub(crate) struct TreePaths<'r> {
    repo: &'r Repository,
    trees: Trees<'r>,
    top: Folder<'r>,
    /// The folders from the top down, each with its own name.
    open: Vec<(Vec<u8>, Folder<'r>)>,
    #[cfg(test)]
    read: usize,
}

impl<'r> TreePaths<'r> {
    pub fn of(repo: &'r Repository, tree: Oid) -> Result<TreePaths<'r>, Error> {
        let trees = Trees::of(repo)?;
        let top = Folder::open(repo, &trees, tree)?;
        Ok(TreePaths::below(repo, trees, top))
    }

    /// The paths of a tree that was read already.
    pub fn in_tree(repo: &'r Repository, tree: Tree<'r>) -> Result<TreePaths<'r>, Error> {
        Ok(TreePaths::below(repo, Trees::of(repo)?, Folder::Odd(tree)))
    }

    fn below(repo: &'r Repository, trees: Trees<'r>, top: Folder<'r>) -> TreePaths<'r> {
        TreePaths {
            repo,
            trees,
            top,
            open: Vec::new(),
            #[cfg(test)]
            read: 0,
        }
    }

    /// The id and the mode at `path`, with the answers of `get_path`: a folder above it that cannot be read is an error.
    pub fn get(&mut self, path: impl AsRef<[u8]>) -> Result<Option<(Oid, u32)>, Error> {
        let path = path.as_ref();
        let end = path.iter().rposition(|byte| *byte == b'/');
        let (folders, name) = end.map_or((None, path), |end| (Some(&path[..end]), &path[end + 1..]));
        let folders = || folders.into_iter().flat_map(|folders| folders.split(|byte| *byte == b'/'));
        let (depth, known) = (folders().count(), folders().zip(&self.open).take_while(|(a, (b, _))| a == b).count());
        if known < depth {
            self.open.truncate(known);
        }
        for (above, folder) in folders().enumerate().skip(known) {
            let Some((id, FOLDER)) = self.at(above).get(folder) else { return Ok(None) };
            self.open.push((folder.to_vec(), Folder::open(self.repo, &self.trees, id)?));
            #[cfg(test)]
            {
                self.read += 1;
            }
        }
        Ok(self.at(depth).get(name))
    }

    /// The folder that has so many above it.
    fn at(&self, depth: usize) -> &Folder<'r> {
        depth.checked_sub(1).map_or(&self.top, |last| &self.open[last].1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::{ErrorCode, ObjectType};
    use std::path::Path;

    const FILE: i32 = 0o100_644;
    const FOLDER: i32 = 0o040_000;

    fn repository(name: &str) -> (std::path::PathBuf, Repository) {
        let folder = std::env::temp_dir().join(format!("sgd-tree-paths-{}-{name}", std::process::id()));
        let repo = Repository::init_bare(&folder).unwrap();
        (folder, repo)
    }

    /// Every path of up to four of these names, in the order of a list and in others, against `get_path`. There are files,
    /// folders, links, submodules and a folder whose tree is missing.
    #[test]
    fn every_path_has_the_answer_that_libgit2_gives_from_the_top() {
        let (folder, repo) = repository("paths");
        let file = repo.blob(b"text").unwrap();
        let gone = Oid::hash_object(ObjectType::Tree, b"gone").unwrap();
        let tree = |entries: &[(&str, Oid, i32)]| {
            let mut builder = repo.treebuilder(None).unwrap();
            // (the builder asks for the objects; the setting is the process's, so the missing one goes in as raw bytes)
            entries.iter().for_each(|(name, id, mode)| drop(builder.insert(name, *id, *mode).unwrap()));
            builder.write().unwrap()
        };
        let low = tree(&[("a", file, FILE), ("b", file, 0o100_755)]);
        let middle = tree(&[("a", low, FOLDER), ("b", file, 0o120_000), ("a-b", low, FOLDER)]);
        let module = repo.blob(b"no commit").unwrap();
        let with_a_hole = {
            let mut raw = Vec::new();
            for (name, id, mode) in [("a", gone, "40000"), ("b", module, "160000"), ("c", low, "40000")] {
                raw.extend_from_slice(format!("{mode} {name}\0").as_bytes());
                raw.extend_from_slice(id.as_bytes());
            }
            repo.odb().unwrap().write(ObjectType::Tree, &raw).unwrap()
        };
        let top = tree(&[("a", middle, FOLDER), ("a-b", low, FOLDER), ("b", file, FILE), ("c", with_a_hole, FOLDER)]);

        let names = ["a", "a-b", "b", "c", "x"];
        let mut paths: Vec<String> = names.map(String::from).to_vec();
        let mut last = paths.clone();
        for _ in 0..3 {
            last = last.iter().flat_map(|path| names.map(|name| format!("{path}/{name}"))).collect();
            paths.extend(last.iter().cloned());
        }
        paths.sort_unstable();
        let whole = repo.find_tree(top).unwrap();
        let mut ours = TreePaths::of(&repo, top).unwrap();
        // (steps that share no divisor with the number of paths, which is 780)
        for step in [1, 7, 779] {
            let (mut found, mut unread) = (0, 0);
            for path in (0..paths.len()).map(|at| &paths[at * step % paths.len()]) {
                let theirs = match whole.get_path(Path::new(path)) {
                    Ok(entry) => Ok(Some((entry.id(), entry.filemode().cast_unsigned()))),
                    Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
                    Err(error) => Err(error.message().to_string()),
                };
                let own = ours.get(path).map_err(|error| error.message().to_string());
                assert_eq!(own, theirs, "{path}, by steps of {step}");
                found += usize::from(theirs.as_ref().is_ok_and(|entry| entry.is_some()));
                unread += usize::from(theirs.is_err());
            }
            // (there: 4 at the top, 3 in `a` and twice 2, 2 in `a-b`, 3 in `c` and 2; not to be read: all below `c/a`)
            assert_eq!((paths.len(), found, unread), (780, 18, 5 + 25));
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The questions about many files of one folder, each with those about the folders above it: every folder is read once.
    #[test]
    fn a_folder_is_read_once_for_all_of_its_files() {
        let (folder, repo) = repository("read-once");
        let file = repo.blob(b"text").unwrap();
        let tree = |name: &str, id: Oid, mode: i32| {
            let mut builder = repo.treebuilder(None).unwrap();
            builder.insert(name, id, mode).unwrap();
            builder.write().unwrap()
        };
        let top = tree("a", tree("b", tree("file", file, FILE), FOLDER), FOLDER);
        let mut paths = TreePaths::of(&repo, top).unwrap();
        for file in ["file", "new", "other"] {
            for path in ["a", "a/b", &format!("a/b/{file}")] {
                assert_eq!(
                    paths.get(path).unwrap().is_some(),
                    !path.ends_with("new") && !path.ends_with("other"),
                    "{path}"
                );
            }
        }
        assert_eq!(paths.read, 2);
        assert_eq!(paths.get("a/x/file").unwrap(), None);
        assert!(paths.get("a/b/file").unwrap().is_some());
        assert_eq!(paths.read, 3, "the folder that was left is read again");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// An index and a tree can have such names on every system.
    #[test]
    fn a_name_that_is_not_text_is_found() {
        let (folder, repo) = repository("bytes");
        let file = repo.blob(b"text").unwrap();
        let mut builder = repo.treebuilder(None).unwrap();
        builder.insert(b"\xe9".as_slice(), file, FILE).unwrap();
        let below = builder.write().unwrap();
        builder.insert(b"\xe8".as_slice(), below, FOLDER).unwrap();
        let mut paths = TreePaths::of(&repo, builder.write().unwrap()).unwrap();
        let mut get = |path: &[u8]| paths.get(path).unwrap();
        assert_eq!(get(b"\xe9"), Some((file, 0o100_644)));
        assert_eq!(get(b"\xe8/\xe9"), Some((file, 0o100_644)));
        assert_eq!((get(b"\xe8/\xe8"), get(b"\xe7/\xe9"), get(b"")), (None, None, None));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
