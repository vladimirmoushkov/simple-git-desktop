//! The incremental workspace status ("Speed up" without Git's file monitor; design note `speedup-native`, 3.1-3.3):
//! the last status of a checkout is kept with the inputs it was read from, and the next one reads again only what a
//! watch of the working folder reported since. The answer is the full scan's: anything the paths cannot vouch for
//! (another index, HEAD, configuration or rule file outside the checkout, a lost event, a link the walk reads through,
//! too many paths) is a full scan.
//!
//! The watch belongs to the caller (`sgd_workspace`'s `CheckoutWatch`), which hands over the paths between two of its
//! positions ([`WatchJournal`]). A position must not repeat across watches (a restarted watch starts past the last one),
//! so a journal that does not start where the kept status was read is never taken for one that does.

use crate::model::{RepositoryStatus, UnreadPath};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What the caller's watch saw in the working folder between two of its positions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchJournal {
    /// Where the paths start: the position the previous status was read at (`now` of the journal that read it).
    pub since: u64,
    /// The position after the paths, taken before this status starts reading: the status is valid there.
    pub now: u64,
    /// The paths that changed, relative to the working folder (`/` or `\` between names); None when the watch cannot
    /// say (it lost events, overflowed, or was not running for the whole span).
    pub paths: Option<Vec<String>>,
}

/// The paths of a journal as the status reads them again: each one is a root whose whole subtree is read, none below
/// another. A path inside a `.git` folder stands for the folder that holds it (a nested repository or a submodule); the
/// checkout's own Git directory is left to the inputs. A `.gitignore` or `.gitattributes` stands for its folder (its rules
/// apply below it; the top folder's are the whole checkout), and the top `.gitmodules` for the whole checkout (it says
/// how each submodule is shown).
pub(crate) struct Scope {
    roots: Vec<String>,
    /// The roots, folded with `core.ignorecase`, for `covers`.
    set: HashSet<String>,
    fold: bool,
    /// Index and HEAD paths in their own spelling, for libgit2's comparison of HEAD with the index, which matches
    /// paths exactly whatever `core.ignorecase` says (the index against the working folder folds them).
    exact: Vec<String>,
}

impl Scope {
    pub(crate) fn new<'a>(paths: impl IntoIterator<Item = &'a str>, fold: bool) -> Scope {
        let mut candidates: Vec<String> = paths.into_iter().filter_map(|path| root_of(path, fold)).collect();
        candidates.sort_by_key(|root| (root.matches('/').count(), root.len()));
        candidates.dedup();
        let mut scope = Scope { roots: Vec::new(), set: HashSet::new(), fold, exact: Vec::new() };
        for root in candidates {
            if !scope.covers(&root) {
                scope.set.insert(scope.folded(&root));
                scope.roots.push(root);
            }
        }
        scope
    }

    /// Adds paths that are always read again (the staged additions and deletions a rename may pair, the submodules).
    pub(crate) fn with(mut self, always: &[String]) -> Scope {
        for path in always {
            if !self.covers(path) {
                self.set.insert(self.folded(path));
                self.roots.push(path.clone());
            }
        }
        // a path added late may cover an earlier root: those are dropped again
        let roots = std::mem::take(&mut self.roots);
        self.set.clear();
        let mut sorted = roots;
        sorted.sort_by_key(|root| (root.matches('/').count(), root.len()));
        for root in sorted {
            if !self.covers(&root) {
                self.set.insert(self.folded(&root));
                self.roots.push(root);
            }
        }
        self
    }

    pub(crate) fn roots(&self) -> &[String] {
        &self.roots
    }

    /// Adds the spellings of the index and HEAD for libgit2: `always` whole, and of `staged` the paths the roots cover.
    pub(crate) fn with_exact(mut self, always: &[String], staged: &[String]) -> Scope {
        let mut exact: Vec<String> = always.to_vec();
        exact.extend(staged.iter().filter(|path| self.covers(path)).cloned());
        exact.sort();
        exact.dedup();
        self.exact = exact;
        self
    }

    /// The paths libgit2 is asked about: the roots and the exact spellings.
    pub(crate) fn pathspecs(&self) -> impl Iterator<Item = &String> {
        self.roots.iter().chain(&self.exact)
    }

    /// Nothing to read again (no root and no exact spelling).
    pub(crate) fn is_empty(&self) -> bool {
        self.roots.is_empty() && self.exact.is_empty()
    }

    /// Whether the whole working folder is a root (a `.gitignore` or `.gitattributes` of the top folder).
    pub(crate) fn is_everything(&self) -> bool {
        self.set.contains("")
    }

    /// Whether `path` (a row of the status: `/` between names, a folder with a trailing `/`) is at or below a root.
    pub(crate) fn covers(&self, path: &str) -> bool {
        if self.set.is_empty() {
            return false;
        }
        if self.set.contains("") {
            return true;
        }
        is_at_or_below(&self.folded(path.trim_end_matches('/')), |name| self.set.contains(name))
    }

    /// Tells of paths of HEAD and the index whether `covers` has them only by other capitals: libgit2, whose comparison of the two
    /// matches paths exactly, is not asked about those. None where capitals count.
    pub(crate) fn covers_by_other_capitals(&self) -> Option<impl Fn(&str) -> bool + '_> {
        let spelled: HashSet<&str> = self.fold.then(|| self.pathspecs().map(String::as_str).collect())?;
        Some(move |path: &str| {
            self.covers(path) && !spelled.contains("") && !is_at_or_below(path, |name| spelled.contains(name))
        })
    }

    fn folded(&self, path: &str) -> String {
        if self.fold { path.to_ascii_lowercase() } else { path.to_string() }
    }
}

/// Whether `is_root` says so of `path` or of a folder above it.
fn is_at_or_below(path: &str, is_root: impl Fn(&str) -> bool) -> bool {
    let above = path.match_indices('/').map(|(end, _)| &path[..end]);
    above.chain([path]).any(is_root)
}

/// The root a journal path stands for (see `Scope`); None for the checkout's own Git directory.
fn root_of(path: &str, fold: bool) -> Option<String> {
    let path = path.replace('\\', "/");
    let path = path.trim_matches('/');
    let is = |part: &str, name: &str| part == name || (fold && part.eq_ignore_ascii_case(name));
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/').filter(|part| !part.is_empty() && *part != ".") {
        if is(part, ".git") {
            return if parts.is_empty() { None } else { Some(parts.join("/")) };
        }
        parts.push(part);
    }
    if parts.last().is_some_and(|last| is(last, ".gitignore") || is(last, ".gitattributes"))
        || (parts.len() == 1 && is(parts[0], ".gitmodules"))
    {
        parts.pop();
    }
    Some(parts.join("/"))
}

/// What a status was read from, besides the working folder: equal inputs and the paths of the journal are all that
/// can change its rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Inputs {
    /// None without an index file.
    pub index: Option<crate::index::IndexStamp>,
    pub tip: Option<git2::Oid>,
    pub branch: Option<String>,
    pub operation: Option<String>,
    /// Every configuration entry (includes resolved), and the rule and attribute files outside the checkout.
    pub config: u64,
    pub ignore: u64,
    /// The attribute files outside the checkout, `config.worktree` and the `info/sparse-checkout` files.
    pub files: u64,
    pub leave_content: bool,
}

/// A digest of every configuration entry, with its level.
pub(crate) fn config_digest(config: &git2::Config) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut digest = std::collections::hash_map::DefaultHasher::new();
    let mut whole = false;
    if let Ok(mut entries) = config.entries(None) {
        loop {
            let entry = match entries.next() {
                Some(Ok(entry)) => entry,
                // an entry that cannot be read hides what comes after it: not the whole configuration
                Some(Err(_)) => break,
                None => {
                    whole = true;
                    break;
                }
            };
            entry.name_bytes().hash(&mut digest);
            // a setting without a value (yes) and one with an empty value (no) are different
            entry.has_value().then(|| entry.value_bytes()).hash(&mut digest);
            (entry.level() as i32).hash(&mut digest);
        }
    }
    if !whole {
        // unreadable: a digest no other read gives, so the next status is a full scan
        std::time::SystemTime::now().hash(&mut digest);
    }
    digest.finish()
}

/// A digest of files outside the checkout the status depends on (see `Inputs::files`).
pub(crate) fn files_digest<'a>(files: impl IntoIterator<Item = &'a Path>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut digest = std::collections::hash_map::DefaultHasher::new();
    for file in files {
        file.hash(&mut digest);
        crate::held_file::read(file).ok().hash(&mut digest);
    }
    digest.finish()
}

/// What a status read leaves for the next incremental one.
#[derive(Clone, Debug)]
pub(crate) struct Kept {
    pub git_directory: PathBuf,
    /// The watch position the status is valid at.
    pub position: u64,
    pub inputs: Inputs,
    pub status: RepositoryStatus,
    /// The unread paths the scan itself found (the index's own exceptions are read again each time).
    pub scanned_unread: Vec<UnreadPath>,
    /// Paths read again every time: staged additions and deletions (a rename pairs them across the checkout) and
    /// submodules.
    pub always: Vec<String>,
    /// Every path whose index entry differs from HEAD, in the index's or HEAD's spelling (see `Scope::exact`).
    pub staged: Vec<String>,
    /// The index entries, for the rule "more than an eighth of them changed: a full scan".
    pub entries: usize,
    /// The walk read through a link: no event comes from below it, so only full scans. So where the disk has a tracked file
    /// under another spelling of its letters: the events name that one.
    pub through_links: bool,
}

/// The kept statuses: the two checkouts read most recently.
#[derive(Default)]
pub(crate) struct StatusCache {
    kept: Mutex<Vec<Kept>>,
}

const KEPT_CHECKOUTS: usize = 2;

impl StatusCache {
    pub(crate) fn get(&self, git_directory: &Path) -> Option<Kept> {
        self.kept.lock().unwrap().iter().find(|kept| kept.git_directory == git_directory).cloned()
    }

    pub(crate) fn put(&self, kept: Kept) {
        let mut all = self.kept.lock().unwrap();
        all.retain(|other| other.git_directory != kept.git_directory);
        all.insert(0, kept);
        all.truncate(KEPT_CHECKOUTS);
    }

    pub(crate) fn forget(&self, git_directory: &Path) {
        self.kept.lock().unwrap().retain(|kept| kept.git_directory != git_directory);
    }
}

/// More paths than this share of the index entries (and at least `PATHS_FLOOR`) are read faster by a full scan.
pub(crate) fn too_many(paths: usize, entries: usize) -> bool {
    const PATHS_FLOOR: usize = 256;
    paths > (entries / 8).max(PATHS_FLOOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_paths_become_roots_none_below_another() {
        let scope = Scope::new(["a/b/c.txt", "a/b", "x\\y.txt", "n/.git/HEAD", ".git/index", "d/.gitignore"], false);
        let mut roots = scope.roots().to_vec();
        roots.sort();
        assert_eq!(roots, ["a/b", "d", "n", "x/y.txt"]);
        assert!(scope.covers("a/b/c/d.txt") && scope.covers("n/") && scope.covers("d/e") && !scope.covers("a/bc"));
        assert!(!Scope::new([".git/HEAD"], false).is_everything());
        assert!(Scope::new([".gitignore"], false).is_everything());
        assert!(Scope::new([".gitattributes"], false).is_everything());
        assert!(Scope::new([".gitmodules"], false).is_everything());
        assert!(Scope::new([".GITMODULES"], true).is_everything());
        assert_eq!(Scope::new(["sub/.gitmodules", "x/.gitattributes"], false).roots(), ["x", "sub/.gitmodules"]);
    }

    /// A name alone on its line is yes, and `name =` is no: the digest must tell the two apart, and take both.
    #[test]
    fn the_digest_takes_a_setting_without_a_value_and_tells_it_from_an_empty_one() {
        let folder = std::env::temp_dir().join(format!("sgd-config-digest-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let digest = |text: &str| {
            let file = folder.join("config");
            std::fs::write(&file, text).unwrap();
            config_digest(&git2::Config::open(&file).unwrap())
        };
        assert_eq!(digest("[x]\n\ty\n"), digest("[x]\n\ty\n"));
        assert_ne!(digest("[x]\n\ty\n"), digest("[x]\n\ty =\n"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn with_ignorecase_roots_and_rows_are_compared_folded() {
        let scope = Scope::new(["Mixed/F1.TXT", "N/.GIT/config"], true);
        assert!(scope.covers("mixed/f1.txt") && scope.covers("n/") && !scope.covers("mixed/f2.txt"));
        assert!(!Scope::new(["Mixed/F1.TXT"], false).covers("mixed/f1.txt"));
        let scope = Scope::new(["a/b.txt"], false).with(&["a".to_string()]);
        assert_eq!(scope.roots(), ["a"]);
        // the index's spelling goes to libgit2 too: its comparison of HEAD with the index does not fold
        let scope = Scope::new(["c/NOTE.LOG", "d/x"], true)
            .with_exact(&["e/added.txt".to_string()], &["c/note.log".to_string(), "f/staged.txt".to_string()]);
        let asked: Vec<&String> = scope.pathspecs().collect();
        assert_eq!(asked, ["d/x", "c/NOTE.LOG", "c/note.log", "e/added.txt"]);
        let scope = Scope::new([], true).with(&["README".into(), "Sub".into()]);
        let other = scope.covers_by_other_capitals().unwrap();
        assert!(["Readme", "sub", "sub/x", "sub/X/y"].iter().all(|path| other(path)));
        assert!(!["README", "Sub", "Sub/x", "readme.txt", "x/README", "Subs"].iter().any(|path| other(path)));
        assert!(Scope::new(["a"], false).covers_by_other_capitals().is_none());
    }

    #[test]
    fn the_cache_keeps_the_two_checkouts_read_last() {
        let cache = StatusCache::default();
        let kept = |name: &str| Kept {
            git_directory: PathBuf::from(name),
            position: 1,
            inputs: Inputs {
                index: None,
                tip: None,
                branch: None,
                operation: None,
                config: 0,
                ignore: 0,
                files: 0,
                leave_content: true,
            },
            status: RepositoryStatus::default(),
            scanned_unread: Vec::new(),
            always: Vec::new(),
            staged: Vec::new(),
            entries: 0,
            through_links: false,
        };
        cache.put(kept("one"));
        cache.put(kept("two"));
        cache.put(kept("three"));
        assert!(cache.get(Path::new("one")).is_none());
        assert!(cache.get(Path::new("two")).is_some() && cache.get(Path::new("three")).is_some());
        cache.forget(Path::new("two"));
        assert!(cache.get(Path::new("two")).is_none());
        assert!(too_many(300, 100) && !too_many(256, 100) && too_many(1_300, 10_000) && !too_many(1_250, 10_000));
    }
}
