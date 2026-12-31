//! Which tracked files Git would look at again: the ones whose file no longer looks as the index entry says.
//!
//! `git status` compares the stat data stored in an index entry (change and modification time, size, and
//! on Unix the inode and owner) with the file. A file that looks the same is clean, without being read; a file whose
//! size differs is modified, without being read; any other difference makes Git read the file, convert it as `git add`
//! does and compare it with the entry's blob. So does a "racy" entry, whose file was written in
//! the second the index was (or later), because the stat data cannot tell then.
//!
//! libgit2 decides the same question with its own reading of the conversion attributes, which differs from Git's in
//! places (quoted patterns, `-text`, `eol` against `autocrlf`, `ident`, filters). The status therefore asks Git's
//! question for every file this module names, and answers it with the shared converter (`native_convert`).

use std::fs::Metadata;
use std::time::SystemTime;

use git2::{Oid, Repository};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use crate::errors::Decline;
use crate::index::{IndexEntry, IndexFile};

/// A tracked file that has to be looked at again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stale {
    /// The path as the index spells it.
    pub path: String,
    /// The size differs from the entry's (and the entry's is not 0): Git calls the file modified without reading it.
    pub resized: bool,
    /// What it looked like, for a note that it need not be read again.
    pub seen: Option<crate::native_notes::Seen>,
}

/// How the stat data of an entry is compared (`core.trustctime`, `core.checkstat`) and the second of the index file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StatRules {
    pub trust_ctime: bool,
    /// `core.checkstat=minimal`: only the modification time and the size.
    pub minimal: bool,
    /// The modification time of the index file, in seconds (0: unknown, nothing is racy).
    pub index_time: i64,
    /// (Probe.) The same to the nanosecond, and whether it is asked.
    pub index_nanos: i128,
    pub by_nanos: bool,
}

/// Whether a file's time is the one its entry has, to the nanosecond: a file that was written twice in one second to the same
/// size has to be read. (libgit2 compares so too. Git's own build compares whole seconds and calls such a file unchanged.) A
/// difference is never an answer by itself: the content decides.
fn same_time(time: std::io::Result<SystemTime>, seconds: u32, nanos: u32) -> bool {
    let since = time.ok().and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok());
    since.is_some_and(|since| since.as_secs() as u32 == seconds && since.subsec_nanos() == nanos)
}

/// Whether the file `metadata` describes has to be looked at again, against the stat data of its index `entry`.
/// None when the entry is not one Git compares (not a stage-0 regular file, assumed unchanged, outside a sparse
/// checkout, intent to add) or the file is clean.
pub(crate) fn check(rules: &StatRules, entry: &IndexEntry, metadata: &Metadata) -> Option<bool> {
    if !entry.is_regular_file()
        || entry.stage != 0
        || entry.assume_valid
        || entry.skip_worktree
        || entry.intent_to_add
        || !metadata.is_file()
    {
        return None;
    }
    compare(rules, entry, metadata)
}

fn compare(rules: &StatRules, entry: &IndexEntry, metadata: &Metadata) -> Option<bool> {
    let stat = entry.stat;
    let size = crate::native_write::size_in_the_index(metadata.len());
    if size != stat.size && stat.size != 0 {
        return Some(true);
    }
    let mut racy = rules.index_time != 0 && rules.index_time <= i64::from(stat.mtime);
    if racy && rules.by_nanos && stat.mtime_nanos != 0 {
        let written = i128::from(stat.mtime) * 1_000_000_000 + i128::from(stat.mtime_nanos);
        racy = rules.index_nanos <= written + 100_000_000;
    }
    let mut stale = racy || size != stat.size || !same_time(metadata.modified(), stat.mtime, stat.mtime_nanos);
    if !stale && rules.trust_ctime && !rules.minimal {
        stale = !same_time(change_time(metadata), stat.ctime, stat.ctime_nanos);
    }
    #[cfg(unix)]
    if !stale && !rules.minimal {
        use std::os::unix::fs::MetadataExt;
        stale = metadata.ino() as u32 != stat.ino
            || metadata.uid() != stat.uid
            || metadata.gid() != stat.gid
            || metadata.dev() as u32 != stat.dev;
    }
    stale.then_some(false)
}

/// What Git calls ctime: the inode change time on Unix, the creation time on Windows (Git for Windows stores it so).
fn change_time(metadata: &Metadata) -> std::io::Result<SystemTime> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let seconds = u64::try_from(metadata.ctime()).unwrap_or(0);
        Ok(SystemTime::UNIX_EPOCH + std::time::Duration::new(seconds, metadata.ctime_nsec() as u32))
    }
    #[cfg(not(unix))]
    {
        metadata.created()
    }
}

/// Compares a tracked file the walk came to with its stage-0 entry: whether libgit2 is to be asked about it (it is something
/// else than the entry says, or looks different in a way `check` does not judge), and the file when its content has to be read.
/// Both can be so. `modes`: the executable bit counts (`core.filemode`).
pub(crate) fn meet(rules: &StatRules, modes: bool, entry: &IndexEntry, metadata: &Metadata) -> (bool, Option<Stale>) {
    if entry.assume_valid || entry.skip_worktree {
        return (false, None);
    }
    // (libgit2 does not know `core.checkstat`: it reads a file with another change time also when that is "minimal")
    let changed_since = rules.minimal
        && rules.trust_ctime
        && !same_time(change_time(metadata), entry.stat.ctime, entry.stat.ctime_nanos);
    if cfg!(unix) && entry.mode == 0o120000 && metadata.file_type().is_symlink() {
        // (the size of a link is the length of its target)
        return (changed_since || compare(rules, entry, metadata).is_some(), None);
    }
    let other = entry.intent_to_add
        || !entry.is_regular_file()
        || !metadata.is_file()
        || (modes && !same_mode(entry, metadata));
    let stale = check(rules, entry, metadata).map(|resized| Stale {
        path: entry.path.clone(),
        resized,
        seen: crate::native_notes::Seen::of(metadata),
    });
    (other || changed_since, stale)
}

/// What stands above a path, as far down as it was looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Above {
    /// Every folder is there.
    Folders,
    /// One of them is not.
    Missing,
    /// A file is in the place of one: nothing can be below it.
    File,
    /// A link (or a junction) is in the place of one. What is behind it is not asked here.
    Link,
    /// One of them could not be looked at.
    Unknown,
}

/// What stands above the paths of an index. A sparse checkout can leave out a hundred thousand files of a few folders, so the
/// answers belong to the folders: each is found once, from the one of the folder it is in, whatever the order of the paths.
pub(crate) struct Folders<'a> {
    directory: &'a Path,
    /// For a folder: what stands above the things in it.
    answers: HashMap<&'a str, Above>,
    /// The folder of the last path. Its other files come next in an index.
    last: (&'a str, Above),
}

impl<'a> Folders<'a> {
    /// `directory` is the working folder, which is taken to be there.
    pub fn new(directory: &'a Path) -> Folders<'a> {
        Folders { directory, answers: HashMap::new(), last: ("", Above::Folders) }
    }

    /// `path` is relative to the working folder, with `/` between its parts. The last part is not looked at.
    pub fn above(&mut self, path: &'a str) -> Above {
        let Some((folder, _)) = path.rsplit_once('/') else { return Above::Folders };
        if self.last.0 != folder {
            self.last = (folder, self.inside(folder));
        }
        self.last.1
    }

    /// What stands above the things in `folder`. (No recursion: a damaged index can have paths of thousands of parts.)
    fn inside(&mut self, folder: &'a str) -> Above {
        let mut unanswered = Vec::new();
        let mut answer = Above::Folders;
        let mut next = Some(folder);
        while let Some(folder) = next {
            if let Some(known) = self.answers.get(folder) {
                answer = *known;
                break;
            }
            unanswered.push(folder);
            next = folder.rsplit_once('/').map(|(outer, _)| outer);
        }
        for folder in unanswered.into_iter().rev() {
            if answer == Above::Folders {
                answer = self.look_at(folder);
            }
            self.answers.insert(folder, answer);
        }
        answer
    }

    fn look_at(&self, folder: &str) -> Above {
        match std::fs::symlink_metadata(self.directory.join(folder)) {
            Ok(found) if found.is_dir() => Above::Folders,
            Ok(found) if found.is_file() => Above::File,
            // (a pipe or a device as well: the caller asks for the path itself then)
            Ok(_) => Above::Link,
            Err(error) if crate::not_there::is_missing(&error) => Above::Missing,
            Err(_) => Above::Unknown,
        }
    }

    /// Whether something can be at `path`. Only what is certain says no: behind a link, and where a folder could not be looked
    /// at, the path itself has to be asked.
    pub fn may_hold(&mut self, path: &'a str) -> bool {
        !matches!(self.above(path), Above::Missing | Above::File)
    }
}

/// What [`look`] found.
pub(crate) enum Looked {
    /// This tracked file changed: its size is another one, or it is only announced (`git add --intent-to-add`).
    Changed(String),
    Paths {
        /// The paths libgit2 is to be asked about: staged, unmerged, gone, a link, a submodule, another kind or mode.
        ask: Vec<String>,
        /// The files whose content tells, the ones that really look different first.
        stale: Vec<Stale>,
    },
}

/// More paths than this are found faster by libgit2's own walk.
pub(crate) const ASK_AT_MOST: usize = 1000;
/// The entries one thread looks at, at least: with 1,000 entries one thread was as fast as two and four took more than three
/// times as long, with 10,000 (on a local and on a network disk) shares of 2,000 and more took longer than those of 1,000.
const ENTRIES_PER_THREAD: usize = 1000;

/// Looks at the tracked files alone, by the paths of the index, as `git diff` does, and compares the
/// index with HEAD without the working folder. Files that are not tracked cost nothing. None: a full scan answers (a
/// folder of the index is a link or a file now, a name is not text, too much is different).
pub(crate) fn look(
    repo: &Repository,
    directory: &Path,
    index: &IndexFile,
    tip: Option<Oid>,
    rules: &StatRules,
    stop: &dyn Fn() -> bool,
) -> Result<Option<Looked>, Decline> {
    if index.entries.iter().any(|entry| entry.invalid_text) {
        return Ok(None);
    }
    // Git does not read through a link in the place of a folder (on Windows it does through a junction)
    let mut folders = Folders::new(directory);
    if index.entries.iter().any(|entry| matches!(folders.above(&entry.path), Above::Link | Above::File)) {
        return Ok(None);
    }
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8));
    let share = index.entries.len().div_ceil(threads).max(ENTRIES_PER_THREAD);
    let parts: Vec<Part> = std::thread::scope(|scope| {
        let mut shares = index.entries.chunks(share);
        let own = shares.next().unwrap_or_default();
        let others: Vec<_> = shares.map(|entries| scope.spawn(|| look_at(directory, entries, rules))).collect();
        let mut parts = vec![look_at(directory, own, rules)];
        parts.extend(
            others.into_iter().map(|part| part.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))),
        );
        parts
    });
    if stop() {
        return Err(Decline::new(crate::scan_gate::SUPERSEDED));
    }
    let (mut ask, mut different, mut racy) = (BTreeSet::new(), Vec::new(), Vec::new());
    for part in parts {
        if let Some(path) = part.changed {
            return Ok(Some(Looked::Changed(path)));
        }
        ask.extend(part.ask);
        different.extend(part.different);
        racy.extend(part.racy);
    }
    if !staged_paths(repo, index, tip, &mut ask)? {
        return Ok(None);
    }
    different.append(&mut racy);
    Ok(Some(Looked::Paths { ask: ask.into_iter().collect(), stale: different }))
}

/// Adds the paths that differ between HEAD's tree and the index. False: a name is not text, or there are more than libgit2 is to
/// be asked about one by one.
pub(crate) fn staged_paths(
    repo: &Repository,
    index: &IndexFile,
    tip: Option<Oid>,
    ask: &mut BTreeSet<String>,
) -> Result<bool, Decline> {
    if let Some(found) = crate::native_rows::compared(repo, index, tip, crate::native_rows::Trees::Read)? {
        ask.extend(found.into_iter().map(|(path, _)| path));
        return Ok(ask.len() <= ASK_AT_MOST);
    }
    let diff = crate::native_rows::index_against_head(repo, tip)?;
    for delta in diff.deltas() {
        for file in [delta.old_file(), delta.new_file()] {
            match file.path_bytes().map(std::str::from_utf8) {
                Some(Ok(path)) => drop(ask.insert(path.to_string())),
                Some(Err(_)) => return Ok(false),
                None => {}
            }
        }
        if ask.len() > ASK_AT_MOST {
            break;
        }
    }
    Ok(ask.len() <= ASK_AT_MOST)
}

#[derive(Default)]
struct Part {
    /// The first file that changed for certain: more is not looked for.
    changed: Option<String>,
    ask: Vec<String>,
    different: Vec<Stale>,
    /// Looks the same, but was written in the second of the index.
    racy: Vec<Stale>,
}

fn look_at(directory: &Path, entries: &[IndexEntry], rules: &StatRules) -> Part {
    let mut part = Part::default();
    let unhurried = StatRules { index_time: 0, ..*rules };
    let mut folders = Folders::new(directory);
    for entry in entries {
        if entry.stage == 0 && entry.assume_valid {
            continue; // Git does not look at the file
        }
        if entry.stage == 0 && entry.skip_worktree && !folders.may_hold(&entry.path) {
            continue; // outside of a sparse checkout, and its folder is not there either
        }
        let found = std::fs::symlink_metadata(directory.join(&entry.path));
        if entry.stage == 0 && entry.skip_worktree && found.is_err() {
            continue; // outside of a sparse checkout, and not there
        }
        if entry.stage == 0 && entry.intent_to_add {
            part.changed = Some(entry.path.clone());
            return part;
        }
        let plain = entry.stage == 0 && entry.is_regular_file() && !entry.skip_worktree;
        let Some(metadata) = found.ok().filter(|found| plain && found.is_file() && same_mode(entry, found)) else {
            part.ask.push(entry.path.clone());
            continue;
        };
        let stale =
            |resized| Stale { path: entry.path.clone(), resized, seen: crate::native_notes::Seen::of(&metadata) };
        match check(rules, entry, &metadata) {
            None => {}
            Some(true) => {
                part.changed = Some(entry.path.clone());
                return part;
            }
            Some(false) if check(&unhurried, entry, &metadata).is_some() => part.different.push(stale(false)),
            Some(false) => part.racy.push(stale(false)),
        }
    }
    part
}

#[cfg(unix)]
pub(crate) fn same_mode(entry: &IndexEntry, metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    (entry.mode & 0o100 != 0) == (metadata.permissions().mode() & 0o100 != 0)
}

#[cfg(not(unix))]
pub(crate) fn same_mode(_: &IndexEntry, _: &Metadata) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 14] = [
        "a",
        "a-b/x",
        "a/b/c/x",
        "a/b/x",
        "a/b/y",
        "a/x",
        "ab/x",
        "b/c/x",
        "b/x",
        "c d/x",
        "c/d/e/f/x",
        "c/x",
        "d",
        "é/x",
    ];

    fn next(state: &mut u64, below: usize) -> usize {
        *state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((*state >> 33) % below as u64) as usize
    }

    /// Whatever is in the place of a folder (nothing, a file, a link to a folder or to nowhere), a path is said to be out of
    /// reach only when the system finds nothing there, and always when a folder above it is missing.
    #[test]
    fn a_missing_folder_answers_for_what_is_below_it_and_nothing_else_does() {
        let root = std::env::temp_dir().join(format!("sgd-folders-{}", std::process::id()));
        let (mut state, mut saved, mut held) = (20_261_224_u64, 0, 0);
        let mut names = NAMES;
        names.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        for round in 0..300 {
            let _ = std::fs::remove_dir_all(&root);
            let work = root.join("work");
            std::fs::create_dir_all(root.join("away/b/c")).unwrap();
            std::fs::create_dir_all(&work).unwrap();
            for file in ["away/x", "away/b/x", "away/b/c/x"] {
                std::fs::write(root.join(file), "x").unwrap();
            }
            for name in names {
                let folders: Vec<&str> = name.match_indices('/').map(|(slash, _)| &name[..slash]).collect();
                let place = if folders.is_empty() { name } else { folders[next(&mut state, folders.len())] };
                let (path, above) = (work.join(place), work.join(place).parent().unwrap().to_path_buf());
                match next(&mut state, 8) {
                    0 | 1 => {
                        let file = work.join(name);
                        let _ =
                            std::fs::create_dir_all(file.parent().unwrap()).and_then(|()| std::fs::write(file, "x"));
                    }
                    2 => drop(std::fs::create_dir_all(path)),
                    3 => drop(std::fs::create_dir_all(above).and_then(|()| std::fs::write(path, "x"))),
                    #[cfg(unix)]
                    4 | 5 => {
                        let to = if next(&mut state, 3) == 0 { root.join("nowhere") } else { root.join("away") };
                        drop(std::fs::create_dir_all(above).and_then(|()| std::os::unix::fs::symlink(to, path)));
                    }
                    _ => {}
                }
            }
            let mut folders = Folders::new(&work);
            for name in names {
                let there = std::fs::symlink_metadata(work.join(name)).is_ok();
                let may = folders.may_hold(name);
                assert!(may || !there, "round {round}: {name} is there");
                let parent = work.join(name).parent().unwrap().to_path_buf();
                let through_link = folders.above(name) == Above::Link;
                assert!(!may || through_link || parent.is_dir(), "round {round}: the folder of {name} is missing");
                saved += usize::from(!may);
                held += usize::from(there);
            }
        }
        let _ = std::fs::remove_dir_all(&root);
        assert!(saved > 500 && held > 500, "{saved} out of reach, {held} there");
    }

    /// The answers don't depend on the order of the paths, and a path of thousands of parts is no trouble.
    #[test]
    fn the_order_and_the_depth_of_the_paths_change_no_answer() {
        let root = std::env::temp_dir().join(format!("sgd-folders-order-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/file"), "x").unwrap();
        // (macOS takes no longer path)
        let there = format!("a/b{}x", "/".repeat(if cfg!(target_os = "macos") { 300 } else { 2000 }));
        let missing = format!("a/{}x", "none/".repeat(2000));
        let below_a_file = format!("a/file/{}x", "b/".repeat(2000));
        let paths = [
            ("x", Above::Folders),
            ("a/x", Above::Folders),
            ("a/b/x", Above::Folders),
            (&there, Above::Folders),
            ("a/b/c/x", Above::Missing),
            ("a/b/c/d/x", Above::Missing),
            (&missing, Above::Missing),
            ("a/file/x", Above::File),
            (&below_a_file, Above::File),
            ("a/filex", Above::Folders),
        ];
        for first in 0..paths.len() {
            for step in [1, 3, 7, 9] {
                let mut folders = Folders::new(&root);
                for at in 0..paths.len() {
                    let (path, expected) = paths[(first + at * step) % paths.len()];
                    assert_eq!(folders.above(path), expected, "{} from {first} by {step}", &path[..path.len().min(20)]);
                }
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A folder that may not be searched says nothing about what is in it: the path itself is asked, as before.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_searched_does_not_answer() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("sgd-folders-closed-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/b/x"), "x").unwrap();
        let mode = |mode| std::fs::set_permissions(root.join("a"), std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o600);
        let as_root = std::fs::symlink_metadata(root.join("a/b")).is_ok(); // (nothing is closed to it)
        let found = Folders::new(&root).above("a/b/x");
        mode(0o700);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, if as_root { Above::Folders } else { Above::Unknown });
    }
}
