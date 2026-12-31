//! Git's ignore rules, read the way Git reads them, to decide which files of the working folder are
//! untracked and which are ignored.
//!
//! libgit2's own answer is not used. Its `does_negate_rule` drops a `!` rule that it believes has no effect, and
//! believes it wrongly: with `logs/*` and then `!.gitkeep`, Git lists a new `logs/.gitkeep` and libgit2 calls it
//! ignored; `*/` hides new files of the top folder. A hidden new file is a file "Stage all" and a commit never see, so
//! the built-in status asks libgit2 only which files it found, and decides here whether Git would ignore each.
//!
//! What is reproduced (the lines are read in `ignore_lines`, the patterns in `path_rule`; the twins are in
//! `tests/native_patterns.rs`):
//!
//! - The sources, in the order Git asks them: the `.gitignore` files from the folder of the path up to the top of the
//!   checkout (a nearer file beats a farther one), then `$GIT_COMMON_DIR/info/exclude`, then `core.excludesFile` (or
//!   else `<xdg>/git/ignore`). In each file the last matching line wins, and a source with a match decides.
//! - A folder that is excluded is not entered: everything below it is ignored whatever a later `!` line says, and a
//!   `.gitignore` inside it is not read. A `!` line can only bring back what its own folder did not exclude.
//! - A line ending in `/` names folders only; a line without a `/` (a trailing one does not count) matches the name
//!   at any depth; a line with a `/` is anchored at the folder of its file; `**`, brackets and escapes as in gitignore's page;
//!   `\#` and `\!` at the start; trailing blanks (not tabs) removed unless escaped; a byte order mark at the top of a
//!   file skipped; `core.ignorecase` folds ASCII letters.
//! - A `.gitignore` that is not on the disk and whose index entry has the skip-worktree bit (a sparse checkout left it
//!   out) is read from the index.
//!
//! What is declined (the whole status, with the reason): a `.gitignore` that is a link or a folder, a file with a NUL
//! byte or above 16 MiB (Git skips a large one with a warning), `core.excludesFile` in a form Git resolves elsewhere.

use crate::Git;
use crate::errors::Decline;
use crate::ignore_lines::IgnoreRules;
use crate::index::{IndexEntry, IndexFile};
use crate::inside::Stands;
use crate::model::RepositoryLocation;
use crate::native_patch::attributes::named_file;
use crate::native_stale::{Stale, StatRules};
use crate::other_repository;
use crate::path_rule::Asked;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// Larger than any real `.gitignore`; Git itself reads up to 100 MB.
const FILE_LIMIT: u64 = 16 * 1024 * 1024;

type Rules = Arc<IgnoreRules>;

/// Where one folder stands: whether it, or a folder above it, is excluded; else the `.gitignore` files that apply
/// below it (the top folder's first, this folder's last), each with the folder it belongs to.
struct Folder {
    excluded: bool,
    stack: Vec<(Vec<u8>, Rules)>,
}

pub(crate) struct Ignore {
    worktree: PathBuf,
    fold: bool,
    /// Names are read from the disk with every accent in one piece (`same_names::composes`).
    composes: bool,
    info: Option<Rules>,
    global: Option<Rules>,
    folders: Mutex<HashMap<Vec<u8>, Arc<Folder>>>,
    /// The `.gitignore` files a sparse checkout left out, by their folder: see [`Ignore::with_left_out`].
    left_out: HashMap<Vec<u8>, LeftOut>,
    /// One of them is in a folder whose name is not text.
    left_out_not_text: bool,
    /// A digest of the files outside the checkout that were read (`info/exclude`, `core.excludesFile`): an incremental
    /// status is valid only while it is the same.
    inputs: u64,
    /// The folders whose `.git` the disk was asked for.
    #[cfg(test)]
    asked_for_git: Mutex<Vec<String>>,
}

/// A `.gitignore` that only the index has, with the skip-worktree bit.
enum LeftOut {
    /// Its content, as the index has it.
    Bytes(Vec<u8>),
    /// Why its content is not known: the rules of its folder are declined with it when they are asked for.
    Unknown(Decline),
    /// Its folder is not on the disk, so nothing in it is listed: read only when a path in it is asked about.
    Later { git_dir: PathBuf, path: String, id: git2::Oid },
}

/// One folder for the walk to list.
struct ToList {
    directory: String,
    /// Only its tracked files are looked at.
    only_tracked: bool,
    /// A junction lies on the way.
    through: bool,
    /// For the first folders of a scoped walk, the names (folded with `core.ignorecase`) of the only entries listed.
    only: Option<Arc<HashSet<String>>>,
}

impl ToList {
    fn new(directory: String, only_tracked: bool, through: bool) -> ToList {
        ToList { directory, only_tracked, through, only: None }
    }
}

enum WorkItem {
    Folder(ToList),
    /// Some of the entries of a large folder, which was listed already.
    Entries(Arc<ToList>, Vec<std::fs::DirEntry>),
}

/// So many entries of one folder are one piece of work: a folder with twice as many is shared among the workers. (The look at
/// each file is what costs, and it waits on the file system.) Few in the unit tests, so that their random folders have pieces too.
const ENTRIES_FOR_A_PIECE: usize = if cfg!(test) { 4 } else { 500 };

/// The folder of a path with `/` between its parts; the top one is empty.
fn parent_of(path: &[u8]) -> &[u8] {
    &path[..path.iter().rposition(|byte| *byte == b'/').unwrap_or(0)]
}

/// So many folders waiting to be listed are worth helper threads, or two of them after so long a time.
const FOLDERS_FOR_HELPERS: usize = 16;
const TIME_FOR_HELPERS: std::time::Duration = std::time::Duration::from_millis(2);

impl Ignore {
    /// `xdg_ignore`: `<xdg>/git/ignore`, which Git reads only when `core.excludesFile` is not set.
    pub(crate) fn new(
        config: &git2::Config,
        xdg_ignore: Option<PathBuf>,
        common_directory: &Path,
        worktree: &Path,
    ) -> Result<Ignore, Decline> {
        let fold = config.get_bool("core.ignorecase").unwrap_or(false);
        use std::hash::{Hash, Hasher};
        let mut digest = std::collections::hash_map::DefaultHasher::new();
        let global = match named_file(config, "core.excludesFile", xdg_ignore)? {
            Some(file) => read_file(&file, false)?
                .inspect(|bytes| bytes.hash(&mut digest))
                .map(|bytes| IgnoreRules::read(&bytes, fold)),
            None => None,
        };
        let info = read_file(&common_directory.join("info").join("exclude"), false)?
            .inspect(|bytes| (1u8, bytes).hash(&mut digest))
            .map(|bytes| IgnoreRules::read(&bytes, fold));
        Ok(Ignore {
            worktree: worktree.to_path_buf(),
            fold,
            composes: crate::same_names::composes(config),
            info: info.map(Arc::new),
            global: global.map(Arc::new),
            folders: Mutex::new(HashMap::new()),
            left_out: HashMap::new(),
            left_out_not_text: false,
            inputs: digest.finish(),
            #[cfg(test)]
            asked_for_git: Mutex::default(),
        })
    }

    /// Reads the `.gitignore` files that a sparse checkout left out from `index`, the way Git does when it finds none on
    /// the disk: only entries with the skip-worktree bit (a rule file that was merely deleted has no rules). The walk's
    /// threads cannot share a repository, so those whose folder is on the disk are read here. The others are not: a walk
    /// never asks for them, a large checkout has many, and in a partial clone their objects may not be there.
    pub(crate) fn with_left_out(mut self, repo: &git2::Repository, index: Option<&IndexFile>) -> Ignore {
        const NAME: &str = ".gitignore";
        let Some(index) = index else { return self };
        for entry in index.left_out_ignore_files().iter().map(|place| &index.entries[*place]) {
            let folder = entry.path.strip_suffix(NAME).unwrap_or_default().trim_end_matches('/');
            if entry.stage != 0 {
                continue;
            }
            if entry.invalid_text {
                self.left_out_not_text = true;
                continue;
            }
            let path = &entry.path;
            let read = if !entry.is_regular_file() {
                LeftOut::Unknown(Decline::new(format!(
                    "{path} is a link or a submodule in the index, which is not read"
                )))
            } else {
                match index.oid(entry) {
                    Err(error) => {
                        LeftOut::Unknown(Decline::new(format!("{path} could not be read ({})", error.message())))
                    }
                    Ok(id) if std::fs::symlink_metadata(self.worktree.join(folder)).is_err() => {
                        LeftOut::Later { git_dir: repo.path().to_path_buf(), path: path.clone(), id }
                    }
                    Ok(id) => left_out_bytes(repo, path, id).map_or_else(LeftOut::Unknown, LeftOut::Bytes),
                }
            };
            self.left_out.insert(folder.as_bytes().to_vec(), read);
        }
        self
    }

    /// A digest of the rule files outside the checkout this instance read.
    pub(crate) fn inputs(&self) -> u64 {
        self.inputs
    }

    /// Whether Git ignores `path` (relative to the checkout, with `/`, no trailing slash); `is_dir` says it is a
    /// folder. Whether the path is tracked is not asked here.
    pub(crate) fn is_ignored(&self, path: &str, is_dir: bool) -> Result<bool, Decline> {
        self.is_ignored_bytes(path.as_bytes(), is_dir)
    }

    /// [`is_ignored`](Self::is_ignored) for a path that may not be text: Git matches the bytes.
    fn is_ignored_bytes(&self, path: &[u8], is_dir: bool) -> Result<bool, Decline> {
        let folder = self.folder(parent_of(path))?;
        if folder.excluded {
            return Ok(true);
        }
        Ok(self.last_match(&folder.stack, path, is_dir).unwrap_or(false))
    }

    /// The folder `directory` (relative, `""` is the top one), read once.
    fn folder(&self, directory: &[u8]) -> Result<Arc<Folder>, Decline> {
        let known =
            |directory: &[u8]| self.folders.lock().expect("the folder table is not poisoned").get(directory).cloned();
        // up to one that is known, and down again
        let mut last = known(directory);
        let mut unknown = Vec::new();
        let mut at = directory;
        while last.is_none() {
            unknown.push(at);
            if at.is_empty() {
                break;
            }
            at = parent_of(at);
            last = known(at);
        }
        for directory in unknown.into_iter().rev() {
            let built = match last {
                None => Folder { excluded: false, stack: self.own_file(b"")?.into_iter().collect() },
                Some(parent) if parent.excluded || self.last_match(&parent.stack, directory, true).unwrap_or(false) => {
                    Folder { excluded: true, stack: Vec::new() }
                }
                Some(parent) => {
                    let mut stack = parent.stack.clone();
                    stack.extend(self.own_file(directory)?);
                    Folder { excluded: false, stack }
                }
            };
            let built = Arc::new(built);
            self.folders.lock().expect("the folder table is not poisoned").insert(directory.to_vec(), built.clone());
            last = Some(built);
        }
        Ok(last.expect("known, or just built"))
    }

    /// The `.gitignore` of a folder, when it has one with a line in it.
    fn own_file(&self, directory: &[u8]) -> Result<Option<(Vec<u8>, Rules)>, Decline> {
        let file = if directory.is_empty() {
            self.worktree.join(".gitignore")
        } else {
            let folder = crate::paths::from_bytes(directory)
                .ok_or_else(|| Decline::new("a folder has a name that is not text"))?;
            self.worktree.join(folder).join(".gitignore")
        };
        let rules = match (crate::first_marks::RULES.run(|| read_file(&file, true))?, self.left_out.get(directory)) {
            (Some(bytes), _) => IgnoreRules::read(&bytes, self.fold),
            (None, Some(LeftOut::Bytes(bytes))) => IgnoreRules::read(bytes, self.fold),
            (None, Some(LeftOut::Unknown(decline))) => return Err(decline.clone()),
            (None, Some(LeftOut::Later { git_dir, path, id })) => {
                let repo = git2::Repository::open(git_dir)
                    .map_err(|error| Decline::new(format!("{path} could not be read ({})", error.message())))?;
                IgnoreRules::read(&left_out_bytes(&repo, path, *id)?, self.fold)
            }
            // (such a name is held in the index as it is shown, so it cannot be told whether it is this folder)
            (None, None) if self.left_out_not_text && std::str::from_utf8(directory).is_err() => {
                return Err(Decline::new(
                    "a .gitignore outside the sparse checkout is in a folder whose name is not text",
                ));
            }
            (None, None) => return Ok(None),
        };
        Ok((!rules.is_empty()).then(|| (directory.to_vec(), Arc::new(rules))))
    }

    /// What the last matching line says: Some(true) when it excludes, Some(false) for a `!` line, None when no line matches.
    /// A nearer file decides before a farther one, and those outside the checkout come last.
    fn last_match(&self, stack: &[(Vec<u8>, Rules)], path: &[u8], is_dir: bool) -> Option<bool> {
        let asked = Asked::new(path, is_dir);
        let inside = stack.iter().rev().find_map(|(folder, rules)| rules.says(&asked.within(folder)));
        inside.or_else(|| [&self.info, &self.global].into_iter().flatten().find_map(|rules| rules.says(&asked)))
    }

    /// The untracked files of the whole checkout, as `git status --untracked-files=all` lists them:
    /// files the index does not hold and no rule ignores, and nested repositories as `folder/`. An excluded folder is
    /// not entered whatever it holds; a folder the index holds as a submodule is not either. Names that are not text
    /// and links to folders (read as folders by Git) are returned in `unread`.
    ///
    /// The folders are read by `threads` workers: opening and listing a folder costs most, and it waits on the file
    /// system, so a checkout of 10,000 folders is walked in a fraction of the time (and beside libgit2's own walk).
    pub(crate) fn walk(&self, tracked: &Tracked<'_>, threads: usize) -> Result<Walked, Decline> {
        self.walk_from(tracked, threads, vec![WorkItem::Folder(ToList::new(String::new(), false, false))])
    }

    /// The part of [`walk`](Self::walk) at and below `roots` (paths relative to the checkout, none below another, not
    /// the top folder): what the whole walk finds there, and nothing else. Each root is looked at as the whole walk
    /// looks at it when it lists the root's folder, so the folders above it are asked the same questions first (an
    /// excluded folder, a submodule, a nested repository, a folder that is gone). None when a link stands on the way to
    /// a root: Git reads through it, and only the whole walk follows that.
    pub(crate) fn walk_scoped(
        &self,
        tracked: &Tracked<'_>,
        threads: usize,
        roots: &[String],
    ) -> Result<Option<Walked>, Decline> {
        let mut by_folder: HashMap<String, HashSet<String>> = HashMap::new();
        for root in roots {
            let (folder, name) = root.rsplit_once('/').unwrap_or(("", root.as_str()));
            by_folder.entry(folder.to_string()).or_default().insert(self.folded(name));
        }
        let mut start = Vec::new();
        for (folder, names) in by_folder {
            match self.reached(tracked, &folder)? {
                Reach::Listed(only_tracked) => {
                    let only = Some(Arc::new(names));
                    start.push(WorkItem::Folder(ToList { directory: folder, only_tracked, through: false, only }));
                }
                Reach::Not => {}
                Reach::ThroughLink => return Ok(None),
            }
        }
        if start.is_empty() {
            return Ok(Some(Walked::default()));
        }
        self.walk_from(tracked, threads, start).map(Some)
    }

    fn folded(&self, name: &str) -> String {
        if self.fold { name.to_ascii_lowercase() } else { name.to_string() }
    }

    /// Whether the whole walk lists `folder`, and how: each folder on the way is asked what `list` asks of it.
    fn reached(&self, tracked: &Tracked<'_>, folder: &str) -> Result<Reach, Decline> {
        let mut only_tracked = false;
        let mut at = 0;
        while at < folder.len() {
            let end = folder[at..].find('/').map_or(folder.len(), |slash| at + slash);
            let path = &folder[..end];
            at = end + 1;
            let full = self.worktree.join(path);
            let metadata = match std::fs::symlink_metadata(&full) {
                Ok(metadata) => metadata,
                Err(error) if crate::not_there::is_absent(&error) => {
                    return Ok(Reach::Not);
                }
                Err(error) => {
                    return Err(Decline::transient(format!("{} could not be read ({error})", full.display())));
                }
            };
            if metadata.file_type().is_symlink() {
                return Ok(Reach::ThroughLink);
            }
            if !metadata.is_dir() || tracked.is_gitlink(path) {
                return Ok(Reach::Not);
            }
            if only_tracked || self.is_ignored(path, true)? {
                if !tracked.holds_files_below(path) {
                    return Ok(Reach::Not);
                }
                only_tracked = true;
                continue;
            }
            if self.is_nested(tracked, path, || full) {
                return Ok(Reach::Not);
            }
        }
        Ok(Reach::Listed(only_tracked))
    }

    /// Whether the folder is another repository, so one row. With a tracked file below it, it never is, and then the disk is
    /// not asked for its `.git`: most folders of a checkout are such ones.
    fn is_nested(&self, tracked: &Tracked<'_>, path: &str, full: impl FnOnce() -> PathBuf) -> bool {
        if tracked.holds_files_below(path) {
            return false;
        }
        #[cfg(test)]
        self.asked_for_git.lock().unwrap().push(path.to_string());
        other_repository::is_at(&full())
    }

    fn walk_from(&self, tracked: &Tracked<'_>, threads: usize, start: Vec<WorkItem>) -> Result<Walked, Decline> {
        struct Work {
            /// The folders still to list, and pieces of large ones.
            queue: Vec<WorkItem>,
            busy: usize,
            found: Walked,
            failed: Option<Decline>,
        }
        let work = Mutex::new(Work { queue: start, busy: 0, found: Walked::default(), failed: None });
        let wake = Condvar::new();
        let started = std::time::Instant::now();
        // Lists folders until none is left; `alone`, until there are enough of them for helpers.
        let list_folders = |alone: bool| {
            loop {
                let item = {
                    let mut state = work.lock().expect("the walk state is not poisoned");
                    loop {
                        if state.failed.is_some() || (state.queue.is_empty() && state.busy == 0) {
                            wake.notify_all();
                            return;
                        }
                        let many = state.queue.len() >= FOLDERS_FOR_HELPERS
                            || (state.queue.len() > 1 && started.elapsed() > TIME_FOR_HELPERS);
                        if alone && many {
                            return;
                        }
                        if let Some(item) = state.queue.pop() {
                            state.busy += 1;
                            break item;
                        }
                        state =
                            crate::first_marks::WAIT.run(|| wake.wait(state).expect("the walk state is not poisoned"));
                    }
                };
                let mut local = Walked::default();
                let mut below = Vec::new();
                // A panic in one folder must not leave `busy` raised: the other workers would wait for it for
                // ever (and `thread::scope` with them). It ends the walk as a refusal, like any other failure.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.list(item, tracked, &mut local, &mut below)
                }))
                .unwrap_or_else(|_| {
                    Err(Decline::new("a folder of the working tree could not be listed (an internal error)"))
                });
                let mut state = work.lock().expect("the walk state is not poisoned");
                state.busy -= 1;
                match outcome {
                    Ok(()) => {
                        state.queue.extend(below);
                        state.found.files.extend(local.files);
                        state.found.nested.extend(local.nested);
                        state.found.unread.extend(local.unread);
                        state.found.closed.extend(local.closed);
                        state.found.stale.extend(local.stale);
                        state.found.ask.extend(local.ask);
                        state.found.known.changed.extend(local.known.changed);
                        state.found.through_links.extend(local.through_links);
                    }
                    Err(decline) => {
                        state.failed.get_or_insert(decline);
                    }
                }
                wake.notify_all();
            }
        };
        // The caller begins by itself. Helpers come when many folders wait, or when listing takes long: a thread costs
        // more than a small checkout, and on a busy computer its start alone can take milliseconds.
        list_folders(threads > 1);
        let more = {
            let state = work.lock().expect("the walk state is not poisoned");
            state.failed.is_none() && !state.queue.is_empty()
        };
        if more {
            std::thread::scope(|scope| {
                for _ in 1..threads {
                    scope.spawn(|| list_folders(false));
                }
                list_folders(false);
            });
        }
        let state = work.into_inner().expect("the walk state is not poisoned");
        match state.failed {
            Some(decline) => Err(decline),
            None => Ok(state.found),
        }
    }

    /// One folder of the walk: its untracked files and nested repositories go to `found`, the folders to enter next to
    /// `below`. The tracked files whose stat data no longer fits the index (`Tracked::with_stat`) go to `found.stale`;
    /// `only_tracked` is a folder a rule ignores that holds tracked files, where nothing else is looked at. Of a large folder
    /// only the names are read, and its entries go to `below` in pieces.
    fn list(
        &self,
        item: WorkItem,
        tracked: &Tracked<'_>,
        found: &mut Walked,
        below: &mut Vec<WorkItem>,
    ) -> Result<(), Decline> {
        let to_list = match item {
            WorkItem::Folder(to_list) => to_list,
            WorkItem::Entries(listed, entries) => return self.look_at(&listed, entries, tracked, found, below),
        };
        let directory = to_list.directory.as_str();
        let folder = if directory.is_empty() { self.worktree.clone() } else { self.worktree.join(directory) };
        let listing =
            crate::first_marks::LIST.run(|| std::fs::read_dir(&folder).map(|entries| entries.collect::<Vec<_>>()));
        let entries = match listing {
            Ok(entries) => entries.into_iter(),
            // (on Windows the same answer can be another program holding it)
            Err(error)
                if cfg!(unix) && tracked.names_closed && error.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                found.closed.push((directory.to_string(), error.to_string()));
                return Ok(());
            }
            Err(error) => {
                return Err(Decline::transient(format!("{} could not be read ({error})", folder.display())));
            }
        };
        let mut entries = entries
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(|error| Decline::transient(format!("{} could not be read ({error})", folder.display())))?;
        if entries.len() < 2 * ENTRIES_FOR_A_PIECE {
            return crate::first_marks::LOOK.run(|| self.look_at(&to_list, entries, tracked, found, below));
        }
        // (the last one is taken first: one worker alone keeps the order of the listing)
        let listed = Arc::new(to_list);
        while !entries.is_empty() {
            let piece = entries.split_off((entries.len() - 1) / ENTRIES_FOR_A_PIECE * ENTRIES_FOR_A_PIECE);
            below.push(WorkItem::Entries(Arc::clone(&listed), piece));
        }
        Ok(())
    }

    /// What `list` does with entries of the folder.
    fn look_at(
        &self,
        listed: &ToList,
        entries: Vec<std::fs::DirEntry>,
        tracked: &Tracked<'_>,
        found: &mut Walked,
        below: &mut Vec<WorkItem>,
    ) -> Result<(), Decline> {
        let ToList { directory, only_tracked, through, only } = listed;
        let (only_tracked, through) = (*only_tracked, *through);
        #[cfg(test)]
        if tests::PANIC_IN_FOLDER.lock().unwrap().as_ref() == Some(directory) {
            panic!("a test makes the listing of {directory} fail");
        }
        let folder = if directory.is_empty() { self.worktree.clone() } else { self.worktree.join(directory) };
        for entry in entries {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                if only_tracked || only.is_some() || tracked.no_untracked {
                    continue;
                }
                let shown = format!("{directory}/{}", name.to_string_lossy());
                found.unread.push((shown.trim_start_matches('/').to_string(), crate::native::NOT_TEXT.to_string()));
                continue;
            };
            let name = &*crate::same_names::listed(&folder, name, self.composes);
            if name == ".git" || (self.fold && name.eq_ignore_ascii_case(".git")) {
                continue;
            }
            if only.as_ref().is_some_and(|names| !names.contains(&self.folded(name))) {
                continue;
            }
            let path = if directory.is_empty() { name.to_string() } else { format!("{directory}/{name}") };
            let kind =
                entry.file_type().map_err(|error| Decline::transient(format!("{path} could not be read ({error})")))?;
            if only_tracked && kind.is_symlink() {
                continue;
            }
            // A junction (or a link to a folder) is a folder to Git, which reads through it and applies the folder
            // patterns to it. Where it stands in the place of a tracked folder it is read as a folder here too.
            let link_folder = cfg!(windows)
                && kind.is_symlink()
                && is_folder_link(
                    || tracked.has_file(&path),
                    || is_made_for_a_folder(&kind),
                    || end_of_a_folder_link(&self.worktree, &entry.path()),
                );
            let replaces_tracked = link_folder && tracked.holds_files_below(&path);
            if link_folder && !replaces_tracked {
                if tracked.no_untracked {
                    continue;
                }
                found.unread.push((
                    path,
                    "it is a link to a folder, which Git may read as a folder and libgit2 as a file".to_string(),
                ));
            } else if kind.is_dir() || replaces_tracked {
                if tracked.is_gitlink(&path) {
                    continue;
                }
                if tracked.no_untracked {
                    if tracked.holds_files_below(&path) {
                        below.push(WorkItem::Folder(ToList::new(path, false, through || replaces_tracked)));
                    }
                    continue;
                }
                if only_tracked || self.is_ignored(&path, true)? {
                    // Not listed, but a tracked file below it can still have changed.
                    if (tracked.stat_wanted() || replaces_tracked) && tracked.holds_files_below(&path) {
                        below.push(WorkItem::Folder(ToList::new(path, true, through || replaces_tracked)));
                    }
                    continue;
                }
                if self.is_nested(tracked, &path, || entry.path()) {
                    found.nested.push(format!("{path}/"));
                    continue;
                }
                below.push(WorkItem::Folder(ToList::new(path, false, through || replaces_tracked)));
            } else if tracked.has_file(&path) {
                if through {
                    found.through_links.push(path.clone());
                }
                if tracked.knows(&self.worktree, &path, &entry, &kind, found) {
                    continue;
                }
                if !tracked.met.is_empty() {
                    tracked.meet(&path, &entry, found);
                } else if let Some(stale) = tracked.stale(&path, &entry) {
                    found.stale.push(stale);
                }
            } else if is_special(&kind) {
                // (a new pipe or socket is no file to Git)
            } else if !only_tracked && !tracked.no_untracked && !self.is_ignored(&path, false)? {
                found.files.push(path);
            }
        }
        Ok(())
    }
}

/// Whether a link is read as a folder. The questions come in the order of what they touch: the index (a tracked link is a file),
/// the link itself, and at last what it leads to, which is looked at inside the checkout and never behind a full path.
fn is_folder_link(
    is_tracked: impl FnOnce() -> bool,
    is_made_for_a_folder: impl FnOnce() -> bool,
    end: impl FnOnce() -> Stands,
) -> bool {
    // (`Elsewhere`: the link says itself that it is one to a folder)
    !is_tracked() && is_made_for_a_folder() && matches!(end(), Stands::Folder | Stands::Elsewhere)
}

/// On Windows a link is made either for a file or for a folder, and the listing says which; a junction is one for a folder.
fn is_made_for_a_folder(kind: &std::fs::FileType) -> bool {
    #[cfg(windows)]
    {
        std::os::windows::fs::FileTypeExt::is_symlink_dir(kind)
    }
    #[cfg(not(windows))]
    {
        let _ = kind;
        false
    }
}

/// A junction leads to a folder, if that is there.
fn end_of_a_folder_link(worktree: &Path, link: &Path) -> Stands {
    if crate::native_write::leading_link::is_symbolic_link(link) {
        return crate::inside::stands_at(worktree, link);
    }
    if std::fs::metadata(link).is_ok_and(|metadata| metadata.is_dir()) { Stands::Folder } else { Stands::Nothing }
}

/// What the disk has under the spelling of the index, when the walk found `file` under another one.
enum Spelled {
    /// The same file: the disk takes both spellings for one name (or it can't be told).
    Same,
    /// Only told on Unix, where the file system numbers its files (`spelled_as`).
    #[cfg_attr(not(unix), allow(dead_code))]
    OtherFile,
    /// Nothing: the disk tells capitals apart although `core.ignorecase` is on (a checkout copied from another system). To Git
    /// the tracked file is deleted, and the one that is there is not listed.
    Gone,
}

/// Whether the file is executable and its entry is not, or the other way round. Windows has no such bit: there no file is, as Git
/// for Windows takes it when `core.filemode` is on (`tests/native_status_lfs.rs`).
fn other_mode(entry: &IndexEntry, metadata: &std::fs::Metadata) -> bool {
    if cfg!(unix) { !crate::native_stale::same_mode(entry, metadata) } else { entry.mode & 0o100 != 0 }
}

fn spelled_as(tracked: &Path, file: &std::fs::DirEntry) -> Spelled {
    match std::fs::symlink_metadata(tracked) {
        Err(error) if crate::not_there::is_absent(&error) => Spelled::Gone,
        #[cfg(unix)]
        Ok(tracked) => {
            use std::os::unix::fs::MetadataExt;
            match file.metadata() {
                Ok(file) if (file.dev(), file.ino()) != (tracked.dev(), tracked.ino()) => Spelled::OtherFile,
                _ => Spelled::Same,
            }
        }
        _ => {
            let _ = file;
            Spelled::Same
        }
    }
}

/// A named pipe, a socket or a device. To open a pipe waits for whoever writes to it, for ever when nobody does.
pub(crate) fn is_special(kind: &std::fs::FileType) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        kind.is_fifo() || kind.is_socket() || kind.is_char_device() || kind.is_block_device()
    }
    #[cfg(not(unix))]
    {
        let _ = kind;
        false
    }
}

/// What the index holds, asked the way Git asks it, for a file and for a folder: with
/// `core.ignorecase` a name is found whatever the case of its letters.
pub(crate) struct Tracked<'a> {
    index: Option<&'a IndexFile>,
    fold: bool,
    /// How the stat data of the entries are compared, when the walk is to name the files that no longer fit them.
    stat: Option<StatRules>,
    /// The walk looks at tracked files only: it lists no untracked file and enters no folder without a tracked one.
    no_untracked: bool,
    /// The submodules (gitlinks), in small letters when folding.
    gitlinks: HashSet<String>,
    /// For each entry whether the walk came to its file, when it is to say so (`with_every_file`).
    met: Vec<AtomicBool>,
    /// The executable bit of a file counts (`core.filemode`); only asked with `met`.
    modes: bool,
    /// A link is a link (`core.symlinks`), not a plain file with its target; only asked with `met`.
    links: bool,
    /// A folder that may not be opened is named (`Walked::closed`) and the walk goes on; else it ends the walk.
    names_closed: bool,
}

impl<'a> Tracked<'a> {
    pub(crate) fn new(index: Option<&'a IndexFile>, fold: bool) -> Tracked<'a> {
        let entries = index.map(|index| index.entries.as_slice()).unwrap_or_default();
        let gitlinks = entries.iter().filter(|entry| entry.mode == 0o160000);
        let gitlinks =
            gitlinks.map(|entry| if fold { entry.path.to_ascii_lowercase() } else { entry.path.clone() }).collect();
        Tracked {
            index,
            fold,
            gitlinks,
            stat: None,
            no_untracked: false,
            met: Vec::new(),
            modes: true,
            links: true,
            names_closed: false,
        }
    }

    /// The walk goes on past a folder that may not be opened, as Git's does, and names it.
    pub(crate) fn naming_closed_folders(mut self) -> Tracked<'a> {
        self.names_closed = true;
        self
    }

    /// The walk also names the tracked files that look other than their entry says.
    pub(crate) fn with_stat(mut self, rules: StatRules) -> Tracked<'a> {
        self.stat = Some(rules);
        self
    }

    /// The walk answers for every tracked file (with `with_stat`): `Walked::ask` has those that look different in another way
    /// than `Walked::stale`, and `not_met` knows the ones it did not come to.
    pub(crate) fn with_every_file(mut self, modes: bool, links: bool) -> Tracked<'a> {
        let entries = self.index.map_or(0, |index| index.entries.len());
        self.met = std::iter::repeat_with(|| AtomicBool::new(false)).take(entries).collect();
        self.modes = modes;
        self.links = links;
        self
    }

    /// The entries whose file the walk did not come to and that Git looks at: gone, below a link or a file, a submodule, or
    /// not merged (these are never counted as met).
    pub(crate) fn not_met(&self) -> impl Iterator<Item = &IndexEntry> {
        let entries = self.index.map(|index| index.entries.as_slice()).unwrap_or_default();
        entries
            .iter()
            .zip(&self.met)
            .filter(|(entry, met)| {
                !met.load(Ordering::Relaxed) && !(entry.stage == 0 && (entry.assume_valid || entry.skip_worktree))
            })
            .map(|(entry, _)| entry)
    }

    /// A tracked name where the walk can tell more than libgit2: a pipe, a socket or a device is modified to Git, which does
    /// not open it (`tests/native_special_files.rs`), and a file under another spelling can be another file.
    fn knows(
        &self,
        worktree: &Path,
        path: &str,
        file: &std::fs::DirEntry,
        kind: &std::fs::FileType,
        found: &mut Walked,
    ) -> bool {
        let special = is_special(kind);
        if !special && !self.fold {
            return false;
        }
        let Some((place, entry)) = self.place(path).and_then(|place| Some((place, self.index?.entries.get(place)?)))
        else {
            return false;
        };
        let compared = entry.stage == 0 && !entry.assume_valid && !entry.skip_worktree && !entry.intent_to_add;
        if entry.path != path && compared {
            match spelled_as(&worktree.join(&entry.path), file) {
                Spelled::Same => {}
                Spelled::OtherFile => return true, // (the walk comes to the entry's own file too)
                Spelled::Gone => {
                    if let Some(met) = self.met.get(place) {
                        met.store(true, Ordering::Relaxed);
                    }
                    found.known.changed.insert(entry.path.clone(), git2::Status::WT_DELETED);
                    return true;
                }
            }
        }
        if !special {
            return false;
        }
        let state = match entry.mode {
            0o120000 => git2::Status::WT_TYPECHANGE,
            _ if entry.is_regular_file() => git2::Status::WT_MODIFIED,
            _ => return false,
        };
        if !compared {
            return false;
        }
        if let Some(met) = self.met.get(place) {
            met.store(true, Ordering::Relaxed);
        }
        found.known.changed.insert(entry.path.clone(), state);
        true
    }

    /// The place of the first entry of a tracked name (with `core.ignorecase`, whatever its case).
    fn place(&self, path: &str) -> Option<usize> {
        if self.fold {
            return self.index?.place_in_any_capitals(path);
        }
        Some(self.index?.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes()))
    }

    /// Compares a tracked file with its entry and notes that it is there.
    fn meet(&self, path: &str, file: &std::fs::DirEntry, found: &mut Walked) {
        let (Some(index), Some(rules)) = (self.index, self.stat.as_ref()) else { return };
        let Some((entry, met)) =
            self.place(path).and_then(|place| Some((index.entries.get(place)?, self.met.get(place)?)))
        else {
            return;
        };
        if entry.stage != 0 {
            return;
        }
        let Ok(metadata) = file.metadata() else { return }; // (gone meanwhile: not met)
        met.store(true, Ordering::Relaxed);
        let looked_at = !entry.assume_valid && !entry.skip_worktree;
        let kind = metadata.file_type();
        let other_type = entry.is_regular_file() && kind.is_symlink() || entry.mode == 0o120000 && kind.is_file();
        // (on Windows a link can be a junction)
        if cfg!(unix) && self.links && looked_at && !entry.intent_to_add && other_type && entry.path == path {
            found.known.changed.insert(entry.path.clone(), git2::Status::WT_TYPECHANGE);
            return;
        }
        let (mut ask, mut stale) = crate::native_stale::meet(rules, false, entry, &metadata);
        let mode = self.modes && looked_at && !ask && other_mode(entry, &metadata);
        if entry.path != path {
            ask = true;
            if let Some(stale) = &mut stale {
                stale.seen = None; // (the file that is read has the spelling of the index)
            }
        }
        if ask {
            found.ask.push(entry.path.clone());
        } else if mode && entry.is_regular_file() {
            found.known.changed.insert(entry.path.clone(), git2::Status::WT_MODIFIED);
            return; // (it is modified, whatever its content)
        }
        found.stale.extend(stale);
    }

    /// Compares `entry`, whose name no folder lists, with what the disk has under it (`metadata`): it takes another spelling of
    /// the letters for the same name. libgit2 calls such a file deleted, so it is not asked. False: it has to be.
    pub(crate) fn meet_by_name(
        &self,
        index: &IndexFile,
        entry: &IndexEntry,
        worktree: &Path,
        metadata: &std::fs::Metadata,
        found: &mut Walked,
    ) -> bool {
        use git2::Status;
        let Some(rules) = &self.stat else { return false };
        let kind = metadata.file_type();
        let changed = match entry.mode {
            // (`describe_submodule` finds what it is)
            0o160000 if kind.is_dir() => Some(Status::WT_MODIFIED),
            0o160000 => return false,
            _ if kind.is_dir() => Some(Status::WT_DELETED),
            _ if is_special(&kind) && entry.is_regular_file() => Some(Status::WT_MODIFIED),
            0o120000 if kind.is_symlink() || (kind.is_file() && !self.links) => {
                let path = worktree.join(&entry.path);
                let content = match kind.is_symlink() {
                    true => std::fs::read_link(&path).map(|to| crate::native_write::worktree_guard::link_bytes(&to)),
                    false => crate::plain_file::read(&path),
                };
                let (Ok(content), Ok(id)) = (content, index.oid(entry)) else { return false };
                let own = crate::object_id::Format::of_id(id).hash(git2::ObjectType::Blob, &content);
                (own.ok() != Some(id)).then_some(Status::WT_MODIFIED)
            }
            0o120000 if kind.is_file() => Some(Status::WT_TYPECHANGE),
            _ if entry.is_regular_file() && kind.is_symlink() && self.links => Some(Status::WT_TYPECHANGE),
            _ if entry.is_regular_file() && kind.is_file() => {
                if self.modes && other_mode(entry, metadata) {
                    Some(Status::WT_MODIFIED)
                } else {
                    let (ask, stale) = crate::native_stale::meet(rules, false, entry, metadata);
                    // (what libgit2 would be asked about is read)
                    let read = || Stale { path: entry.path.clone(), resized: false, seen: None };
                    found.stale.extend(stale.or_else(|| ask.then(read)));
                    None
                }
            }
            _ => return false,
        };
        found.known.changed.extend(changed.map(|changed| (entry.path.clone(), changed)));
        found.known.there.insert(entry.path.clone());
        true
    }

    /// The walk leaves out every untracked file, and asks no ignore rule.
    pub(crate) fn without_untracked(mut self, leave_out: bool) -> Tracked<'a> {
        self.no_untracked = leave_out;
        self
    }

    fn stat_wanted(&self) -> bool {
        self.stat.is_some()
    }

    /// The stage-0 entry of a tracked file the walk found (with `core.ignorecase`, whatever its case).
    fn entry(&self, path: &str) -> Option<&IndexEntry> {
        let index = self.index?;
        if self.fold {
            index.entries.get(index.place_in_any_capitals(path)?).filter(|entry| entry.stage == 0)
        } else {
            index.find(path)
        }
    }

    /// The file when its stat data no longer fits its entry (see `native_stale`).
    fn stale(&self, path: &str, found: &std::fs::DirEntry) -> Option<Stale> {
        let rules = self.stat.as_ref()?;
        let entry = self.entry(path)?;
        if !entry.is_regular_file() {
            return None;
        }
        let metadata = found.metadata().ok()?;
        let resized = crate::native_stale::check(rules, entry, &metadata)?;
        // (a file under another spelling is not the one that is read)
        let seen = (entry.path == path).then(|| crate::native_notes::Seen::of(&metadata)).flatten();
        Some(Stale { path: entry.path.clone(), resized, seen })
    }

    pub(crate) fn has_file(&self, path: &str) -> bool {
        if self.fold {
            self.index.is_some_and(|index| index.place_in_any_capitals(path).is_some())
        } else {
            // (not `find`, which gives the stage-0 entry only: an unmerged file has none, and it is tracked)
            self.index.is_some_and(|index| {
                let at = index.entries.partition_point(|entry| entry.path.as_bytes() < path.as_bytes());
                index.entries.get(at).is_some_and(|entry| entry.path == path)
            })
        }
    }

    pub(crate) fn is_gitlink(&self, path: &str) -> bool {
        if self.gitlinks.is_empty() {
            return false;
        }
        self.gitlinks.contains(&if self.fold { path.to_ascii_lowercase() } else { path.to_string() })
    }

    /// Whether the index has an entry below the folder `path` (Git then reads the folder, not a nested repository).
    fn holds_files_below(&self, path: &str) -> bool {
        let Some(index) = self.index else { return false };
        if self.fold {
            return index.is_below_in_any_capitals(path);
        }
        let prefix = format!("{path}/");
        let at = index.entries.partition_point(|entry| entry.path.as_bytes() < prefix.as_bytes());
        index.entries.get(at).is_some_and(|entry| entry.path.starts_with(&prefix))
    }
}

/// Whether the whole walk lists a folder: `Listed(only_tracked)`, `Not` (it is gone, excluded without tracked files, a
/// submodule or a nested repository, or below one), or a link stands on the way.
enum Reach {
    Listed(bool),
    Not,
    ThroughLink,
}

/// What `Ignore::walk` found.
#[derive(Default)]
pub(crate) struct Walked {
    pub files: Vec<String>,
    pub nested: Vec<String>,
    pub unread: Vec<(String, String)>,
    /// Folders that may not be opened, with the reason (only with `Tracked::naming_closed_folders`).
    pub closed: Vec<(String, String)>,
    /// Tracked files that look other than their index entry says (only when the walk was asked for them).
    pub stale: Vec<Stale>,
    /// Tracked files that libgit2 is to be asked about (only with `Tracked::with_every_file`).
    pub ask: Vec<String>,
    /// Files and links of the index whose file the walk did not come to and libgit2 is asked about.
    pub gone: Vec<String>,
    /// What needs no question to libgit2 (only with `Tracked::with_every_file`).
    pub known: crate::native_rows::Known,
    /// The walk looked at every tracked file (only with `Tracked::with_every_file`).
    pub every_file: bool,
    /// Tracked files found below a junction that stands where a tracked folder was: Git reads through the junction, so
    /// they are there, whatever libgit2 (which does not) says.
    pub through_links: Vec<String>,
}

/// A file Git reads for patterns: None when it is missing. `no_follow` is a `.gitignore` of the checkout, which Git
/// opens without following links (and skips with a warning); it is declined here, as `.gitattributes` are.
fn read_file(file: &Path, no_follow: bool) -> Result<Option<Vec<u8>>, Decline> {
    let transient =
        |error: std::io::Error| Decline::transient(format!("{} could not be read ({error})", file.display()));
    let metadata = match std::fs::symlink_metadata(file) {
        Ok(metadata) => metadata,
        Err(error) if crate::not_there::is_absent(&error) => return Ok(None),
        Err(error) => return Err(transient(error)),
    };
    let metadata = if crate::links::is_link(&metadata) {
        if no_follow {
            return Err(Decline::new(format!("{} is a link, which Git does not read", file.display())));
        }
        match std::fs::metadata(file) {
            Ok(metadata) => metadata,
            Err(error) if crate::not_there::is_missing(&error) => return Ok(None),
            Err(error) => return Err(transient(error)),
        }
    } else {
        metadata
    };
    if !metadata.is_file() {
        if no_follow {
            return Err(Decline::new(format!("{} is not a file", file.display())));
        }
        return Ok(None);
    }
    if metadata.len() > FILE_LIMIT {
        return Err(Decline::new(format!("{} is larger than {} MiB", file.display(), FILE_LIMIT / 1024 / 1024)));
    }
    let bytes = match crate::plain_file::read(file) {
        Ok(bytes) => bytes,
        // Git warns and goes on without the file (`native_unreadable_rules.rs`). On Windows the same answer can be
        // another program holding it, so it stays a read to be tried again.
        Err(error) if cfg!(unix) && error.kind() == std::io::ErrorKind::PermissionDenied => return Ok(None),
        Err(error) => return Err(transient(error)),
    };
    if bytes.contains(&0) {
        return Err(Decline::new(format!("{} has a NUL byte", file.display())));
    }
    Ok(Some(bytes))
}

/// The content of `path`, a `.gitignore` that is only in the index, within the limits of [`read_file`].
fn left_out_bytes(repo: &git2::Repository, path: &str, id: git2::Oid) -> Result<Vec<u8>, Decline> {
    let unread = |error: git2::Error| {
        Decline::new(format!("{path} is outside the sparse checkout and could not be read ({})", error.message()))
    };
    let (size, _) = repo.odb().and_then(|odb| odb.read_header(id)).map_err(unread)?;
    if size as u64 > FILE_LIMIT {
        return Err(Decline::new(format!("{path} is larger than {} MiB", FILE_LIMIT / 1024 / 1024)));
    }
    let bytes = repo.find_blob(id).map_err(unread)?.content().to_vec();
    if bytes.contains(&0) {
        return Err(Decline::new(format!("{path} has a NUL byte")));
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------------------------------------------
// The question other code asks: is this path ignored?

/// What Git's rules say about one path (see [`Git::paths_ignored`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IgnoreAnswer {
    /// Git ignores it: a rule matches it, or a folder above it is excluded.
    Ignored,
    /// Git does not ignore it: no rule matches, a `!` rule brings it back, or the index holds it.
    NotIgnored,
    /// The rules cannot be read the way Git reads them (the reason says why). A caller must not take this for either
    /// answer: a guard refuses, a list shows the path.
    CannotTell(String),
}

impl Git {
    /// Whether Git ignores each of `paths`, as `git check-ignore` answers for them (without `--no-index`):
    ///
    /// - a path is relative to the working folder, written with `/`; a trailing `/` says it is a folder, otherwise it
    ///   is a folder when the working folder has one of that name and a file when not (a link is a file);
    /// - a path the index holds (a file, or a submodule) is `NotIgnored` whatever the rules say: Git never ignores a
    ///   tracked file;
    /// - a path below an excluded folder is `Ignored` even when a later `!` rule names it, and even when the index
    ///   holds other files in that folder (`out/new.txt` under `out/`);
    /// - a folder is asked as a folder (`build/` as `build/`), so a rule ending in `/` matches it.
    ///
    /// The rule files are read once for the whole call, the answers come in the order of `paths`.
    pub fn paths_ignored(&self, location: &RepositoryLocation, paths: &[&str]) -> Vec<IgnoreAnswer> {
        let everything = |reason: String| vec![IgnoreAnswer::CannotTell(reason); paths.len()];
        match IgnoreSetup::new(self, location) {
            Ok(setup) => setup.answers(paths),
            Err(decline) => everything(decline.to_string()),
        }
    }

    /// [`paths_ignored`](Self::paths_ignored) for paths that may not be text: Git matches the bytes. (The index of this
    /// engine has such a name as it is shown, so where one looks like the path it cannot be told.)
    pub(crate) fn paths_ignored_bytes(&self, location: &RepositoryLocation, paths: &[Vec<u8>]) -> Vec<IgnoreAnswer> {
        let setup = match IgnoreSetup::new(self, location) {
            Ok(setup) => setup,
            Err(decline) => return vec![IgnoreAnswer::CannotTell(decline.to_string()); paths.len()],
        };
        let tracked = Tracked::new(setup.index.as_deref(), setup.fold);
        paths
            .iter()
            .map(|path| match std::str::from_utf8(path) {
                Ok(path) => setup.answer(path, &tracked),
                Err(_) => setup.answer_bytes(path, &tracked),
            })
            .collect()
    }
}

/// The rules of a checkout, for more than one question.
pub(crate) struct IgnoreSetup {
    worktree: PathBuf,
    ignore: Ignore,
    index: Option<Arc<IndexFile>>,
    fold: bool,
}

impl IgnoreSetup {
    pub(crate) fn new(git: &Git, location: &RepositoryLocation) -> Result<IgnoreSetup, Decline> {
        use crate::errors::OrDecline;
        git.standard_attribute_files_reason()?;
        let worktree = location.worktree_path.as_ref().or_decline("the repository has no working folder")?;
        let lease = git.engine().open(git, worktree, location).or_decline("the repository cannot be opened")?;
        IgnoreSetup::of(git, location, lease.repository())
    }

    /// The rules for an operation, by the settings its repository has.
    pub(crate) fn of(
        git: &Git,
        location: &RepositoryLocation,
        repo: &git2::Repository,
    ) -> Result<IgnoreSetup, Decline> {
        use crate::errors::OrDecline;
        git.standard_attribute_files_reason()?;
        let worktree = location.worktree_path.as_ref().or_decline("the repository has no working folder")?;
        let config = repo.config().or_decline("the configuration cannot be read")?;
        let index_path = location.git_directory.join("index");
        let index = if index_path.exists() {
            let ids =
                git.format_at(&location.git_directory).or_decline("the format of the object ids cannot be read")?;
            let index = git.engine().indexes.read(&index_path, ids).or_decline("the index cannot be read")?;
            if let Some(why) = crate::native_write::kind_not_read(&index) {
                return Err(Decline::new(why));
            }
            Some(index)
        } else {
            None
        };
        let ignore = Ignore::new(&config, git.standard_ignore_file()?, &location.common_directory, worktree)?
            .with_left_out(repo, index.as_deref());
        let fold = config.get_bool("core.ignorecase").unwrap_or(false);
        Ok(IgnoreSetup { worktree: worktree.clone(), ignore, index, fold })
    }

    /// [`Git::paths_ignored`] by these rules.
    pub(crate) fn answers(&self, paths: &[&str]) -> Vec<IgnoreAnswer> {
        let tracked = Tracked::new(self.index.as_deref(), self.fold);
        paths.iter().map(|path| self.answer(path, &tracked)).collect()
    }

    /// The untracked files at and below the folder `path`, as the status lists them. None below a link.
    pub(crate) fn untracked_below(&self, tracked: &Tracked<'_>, path: &str) -> Result<Option<Walked>, Decline> {
        self.ignore.walk_scoped(tracked, 1, &[path.to_string()])
    }

    /// The index as a walk asks about it: made once for all walks of an action, it goes through every entry.
    pub(crate) fn tracked(&self) -> Tracked<'_> {
        Tracked::new(self.index.as_deref(), self.fold)
    }

    /// What the rules say of `path`, whether it is tracked or not. The `.gitignore` files are read when a path below
    /// their folder is asked about for the first time.
    pub(crate) fn excludes(&self, path: &str, is_dir: bool) -> Result<bool, Decline> {
        self.ignore.is_ignored(path, is_dir)
    }

    /// The answer for a path that is not text, with a `/` at the end for a folder.
    fn answer_bytes(&self, path: &[u8], tracked: &Tracked<'_>) -> IgnoreAnswer {
        let (bare, is_dir) = path.strip_suffix(b"/").map_or((path, false), |folder| (folder, true));
        let shown = String::from_utf8_lossy(bare);
        if tracked.has_file(&shown) || tracked.is_gitlink(&shown) {
            return IgnoreAnswer::CannotTell(format!("{shown} is not UTF-8 text, and the index has a name like it"));
        }
        match self.ignore.is_ignored_bytes(bare, is_dir) {
            Ok(true) => IgnoreAnswer::Ignored,
            Ok(false) => IgnoreAnswer::NotIgnored,
            Err(decline) => IgnoreAnswer::CannotTell(decline.to_string()),
        }
    }

    fn answer(&self, path: &str, tracked: &Tracked<'_>) -> IgnoreAnswer {
        let is_dir_given = path.ends_with('/');
        let bare = path.trim_end_matches('/');
        if bare.is_empty()
            || bare.starts_with('/')
            || bare.contains('\\')
            || bare
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == ".." || part.eq_ignore_ascii_case(".git"))
        {
            return IgnoreAnswer::CannotTell(format!("{path} is not a path inside the working folder"));
        }
        if tracked.has_file(bare) || tracked.is_gitlink(bare) {
            return IgnoreAnswer::NotIgnored;
        }
        let is_dir = is_dir_given
            || std::fs::symlink_metadata(self.worktree.join(bare)).is_ok_and(|metadata| metadata.file_type().is_dir());
        match self.ignore.is_ignored(bare, is_dir) {
            Ok(true) => IgnoreAnswer::Ignored,
            Ok(false) => IgnoreAnswer::NotIgnored,
            Err(decline) => IgnoreAnswer::CannotTell(decline.to_string()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A folder (of the walk) whose listing panics, for the test below only (the product has no such switch).
    pub(super) static PANIC_IN_FOLDER: Mutex<Option<String>> = Mutex::new(None);

    /// What a link leads to is the last question, and only about one that is made for a folder and is no file of the index.
    #[test]
    fn a_link_is_asked_itself_before_what_it_leads_to() {
        use Stands::*;
        // a file of the index, made for a folder, what it leads to | what was asked, read as a folder
        for (tracked, for_a_folder, leads_to, asked, folder) in [
            (true, true, Folder, "index", false),
            (true, false, Folder, "index", false),
            (false, false, Folder, "index link", false),
            (false, true, Folder, "index link end", true),
            (false, true, Elsewhere, "index link end", true),
            (false, true, File, "index link end", false),
            (false, true, Nothing, "index link end", false),
            (false, true, Other, "index link end", false),
        ] {
            let said = std::cell::RefCell::new(Vec::new());
            let say = |question, answer| {
                said.borrow_mut().push(question);
                answer
            };
            let end = || {
                said.borrow_mut().push("end");
                leads_to
            };
            let read = is_folder_link(|| say("index", tracked), || say("link", for_a_folder), end);
            let what = format!("in the index {tracked}, for a folder {for_a_folder}, {leads_to:?}");
            assert_eq!((read, said.take().join(" ").as_str()), (folder, asked), "{what}");
        }
    }

    /// H1 of the review of the guards: a panic in one folder left `busy` raised, so the other workers waited for it for
    /// ever and every later status read of the checkout with them. It ends the walk with a refusal now.
    #[test]
    fn a_panic_in_a_folder_ends_the_walk_with_a_refusal_and_does_not_hang() {
        let root = std::env::temp_dir().join(format!("sgd-walk-panic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["one", "two", "sgd-panic-here", "three/inside"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("f.txt"), "x").unwrap();
        }
        // (so many that several workers share the folder)
        for n in 0..5 * ENTRIES_FOR_A_PIECE {
            std::fs::write(root.join("sgd-panic-here").join(format!("{n}.txt")), "x").unwrap();
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        let walked_root = root.clone();
        std::thread::spawn(move || {
            let config = git2::Config::new().unwrap();
            let ignore = Ignore::new(&config, None, &walked_root.join(".git"), &walked_root).unwrap();
            let tracked = Tracked::new(None, false);
            *PANIC_IN_FOLDER.lock().unwrap() = Some("sgd-panic-here".to_string());
            let first = ignore.walk(&tracked, 4).map(|walked| walked.files.len());
            *PANIC_IN_FOLDER.lock().unwrap() = None;
            let second = ignore.walk(&tracked, 4).map(|walked| walked.files.len());
            let _ = sender.send((first, second));
        });
        let (first, second) = receiver
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the walk must end, not wait for the panicked worker");
        let _ = std::fs::remove_dir_all(&root);
        assert!(first.is_err(), "a panic in a folder is a refusal, never a list of files");
        assert_eq!(second.unwrap(), 4 + 5 * ENTRIES_FOR_A_PIECE, "the next walk works");
    }

    /// The index answers first: the disk is asked for a `.git` only in a folder without a tracked file.
    #[test]
    fn a_folder_with_a_tracked_file_is_not_asked_for_a_git() {
        let work = std::env::temp_dir().join(format!("sgd-walk-asks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let write = |file: &str| {
            std::fs::create_dir_all(work.join(file).parent().unwrap()).unwrap();
            std::fs::write(work.join(file), "x").unwrap();
        };
        write("a.txt");
        let repository = git2::Repository::init(&work).unwrap();
        let mut index = repository.index().unwrap();
        for file in ["Capital/f", "old/deep/f", "old/has-a-git/f"] {
            write(file);
            index.add_path(Path::new(file)).unwrap();
        }
        index.write().unwrap();
        std::fs::rename(work.join("Capital"), work.join("capital")).unwrap();
        write("new/deep/f");
        write("old/has-a-git/new");
        for other in ["old/has-a-git", "old/nested"] {
            git2::Repository::init(work.join(other)).unwrap();
        }
        let read = crate::index::read_index(&work.join(".git/index"), crate::object_id::Format::Sha1).unwrap();
        let config = git2::Config::new().unwrap();
        let sorted = |mut names: Vec<String>| {
            names.sort();
            names
        };
        for fold in [false, true] {
            let ignore = Ignore { fold, ..Ignore::new(&config, None, &work.join(".git"), &work).unwrap() };
            let asked = || sorted(std::mem::take(&mut *ignore.asked_for_git.lock().unwrap()));
            let tracked = Tracked::new(Some(&read), fold);
            let found = ignore.walk(&tracked, 4).unwrap();
            // (without `core.ignorecase` the folder `capital` is not that of the tracked file)
            let new = |names: &[&str]| -> Vec<String> {
                names
                    .iter()
                    .filter(|name| !(fold && name.starts_with("capital")))
                    .map(|name| name.to_string())
                    .collect()
            };
            assert_eq!(asked(), new(&["capital", "new", "new/deep", "old/nested"]), "core.ignorecase {fold}");
            assert_eq!(sorted(found.files), new(&["a.txt", "capital/f", "new/deep/f", "old/has-a-git/new"]));
            assert_eq!(found.nested, ["old/nested/"]);
            // (the way to the folders where a change was told)
            let roots = ["old/deep/f", "old/has-a-git/new", "new/deep/f"].map(String::from);
            assert!(ignore.walk_scoped(&tracked, 4, &roots).unwrap().is_some());
            assert_eq!(asked(), ["new", "new/deep"], "core.ignorecase {fold}");
        }
        let _ = std::fs::remove_dir_all(&work);
    }
}
