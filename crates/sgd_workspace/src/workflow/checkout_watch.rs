//! Port of `Workflow/CheckoutWatch.cs`.
//!
//! The open checkout's change signal, from the platform's `FileWatcher`: its working tree, the repository's common Git
//! directory and the checkout's own Git directory, each watched recursively. Every event that can change what a
//! refresh shows moves `sequence` on. Left out: object files (`objects/`), the fsmonitor daemon's files, and the
//! checkout's own index and its lock (the index is in the repository stamp, and Git rewrites it when a status takes
//! the optional lock). Lost events (buffer overflow, a watcher failure) count as a change; so does every write the app
//! runs (`mark_changed`). Thread-safe: events arrive on worker threads.
//!
//! Each root's events are matched against paths spelled like that root (Git may name the Git directory with a long
//! path where the checkout was opened by a short or differently cased one), so the Git directories are watched as
//! roots of their own and the working tree's watch leaves its `.git` folder to them.
//!
//! The working tree's events also go to a bounded journal of paths (`journal_since`), from which the status reads again
//! only what changed (`sgd_core::Git::status_since`, design note `speedup-native` 3.2): at most `JOURNAL_PATHS` paths or
//! `JOURNAL_BYTES` bytes; past that, or after lost events, it answers only for later positions.
//!
//! Deviation: the watches start on a thread of their own (C#: `Task.Run`).

use std::collections::{HashMap, VecDeque};
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use sgd_core::RepositoryLocation;

use crate::platform::{ChangedCallback, FileWatcher, WatchHandle};
use crate::settings::PathKeys;

/// One watched folder and the paths below it whose events do not count (folders end with a separator).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub folder: String,
    pub ignored_folders: Vec<String>,
    pub ignored_files: Vec<String>,
    /// The working tree (its events go to the journal); the Git directories are not.
    pub working_tree: bool,
}

/// The most paths the journal holds.
pub const JOURNAL_PATHS: usize = 50_000;
/// The most bytes of paths the journal holds.
pub const JOURNAL_BYTES: usize = 8 * 1024 * 1024;
/// How long the journal waits for the working tree's watch to hand over what the system queued (design: 500 ms).
pub const DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// The working tree's changed paths, each with the `sequence` of its event, oldest first.
#[derive(Default)]
struct Journal {
    paths: VecDeque<(u64, String)>,
    bytes: usize,
    /// The journal answers only for positions at or after this one: what happened before was dropped (lost events,
    /// too many paths, another checkout, a position already read past).
    floor: u64,
}

impl Journal {
    fn clear_from(&mut self, floor: u64) {
        self.paths.clear();
        self.bytes = 0;
        self.floor = self.floor.max(floor);
    }

    /// `path` (relative, `/` between names) changed at `sequence`; None: events were lost there.
    fn record(&mut self, sequence: u64, path: Option<String>) {
        let Some(path) = path else {
            self.clear_from(sequence);
            return;
        };
        if self.paths.len() >= JOURNAL_PATHS || self.bytes + path.len() > JOURNAL_BYTES {
            self.clear_from(sequence);
            return;
        }
        self.bytes += path.len();
        self.paths.push_back((sequence, path));
    }

    /// Nothing at or before `position` is asked for again.
    fn forget_until(&mut self, position: u64) {
        while self.paths.front().is_some_and(|(sequence, _)| *sequence <= position) {
            if let Some((_, path)) = self.paths.pop_front() {
                self.bytes -= path.len();
            }
        }
        self.floor = self.floor.max(position);
    }
}

impl Root {
    pub fn ignores(&self, path: &str) -> bool {
        self.ignored_folders.iter().any(|folder| PathKeys::starts_with(path, folder))
            || self.ignored_files.iter().any(|file| PathKeys::equals(path, file))
    }
}

struct Watched {
    location: RepositoryLocation,
    /// Every root's watch under one handle (one thread on Windows), drained before the journal is read.
    watch: WatchHandle,
    /// The working tree is watched (its events feed the journal).
    tree: bool,
    complete: bool,
    /// An event handler panicked: the platform's watcher thread would have ended with it, and the signal can no longer
    /// be trusted, so the checkout is not "watched" any more (every activation reads the status again).
    failed: Arc<AtomicBool>,
}

impl Watched {
    /// Every root is followed, now as at the start.
    fn is_running(&self) -> bool {
        self.complete && self.watch.is_whole() && !self.failed.load(Ordering::SeqCst)
    }
}

/// C#: `CheckoutWatch`.
pub struct CheckoutWatch {
    watcher: Option<Arc<dyn FileWatcher>>,
    current: Mutex<Option<Arc<Watched>>>,
    folders: Mutex<HashMap<String, u64>>,
    sequence: AtomicU64,
    generation: AtomicU64,
    /// Working-tree events are numbered and recorded under this lock, so a position read under it has every path
    /// before it.
    journal: Mutex<Journal>,
    /// Where the last status's journal ended (`journal_for_status`).
    status_position: Mutex<u64>,
    /// Told the object folder whose packs Git replaces or is about to.
    packs_change: OnceLock<PacksChange>,
}

type PacksChange = Box<dyn Fn(&Path) + Send + Sync>;

/// The object folder whose packs a change of `path` announces: a file of `objects/pack` or `objects/info` (the commit graph,
/// the lock of a new list), or the lock of `git gc` and `git maintenance`. Also for the repositories below `modules`.
fn packs_changed_by(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    if name.starts_with("gc.pid") {
        return Some(path.parent()?.join("objects"));
    }
    path.ancestors().take(3).find_map(|folder| {
        let (last, parent) = (folder.file_name()?, folder.parent()?);
        let announced = last == "pack" || last == "info" || last == "maintenance.lock";
        (announced && parent.file_name()? == "objects").then(|| parent.to_path_buf())
    })
}

impl CheckoutWatch {
    /// Calls `told` with the object folder whenever its packs change or `git gc` starts, on the watcher's thread.
    pub fn on_packs_change(&self, told: impl Fn(&Path) + Send + Sync + 'static) {
        let _ = self.packs_change.set(Box::new(told));
    }

    pub fn new(watcher: Option<Arc<dyn FileWatcher>>) -> Arc<Self> {
        Arc::new(CheckoutWatch {
            watcher,
            current: Mutex::new(None),
            folders: Mutex::new(HashMap::new()),
            sequence: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            journal: Mutex::new(Journal::default()),
            status_position: Mutex::new(0),
            packs_change: OnceLock::new(),
        })
    }

    /// The journal for the next status of `location` (`sgd_core::Git::status_since`): from where the last one ended to
    /// now, and that position moves to now. A status whose answer is lost (cancelled, failed, read in the wrong order)
    /// costs nothing but a full read next time: the engine reads only the journal's paths when the journal starts where
    /// its last answer was read.
    pub fn journal_for_status(&self, location: &RepositoryLocation) -> sgd_core::WatchJournal {
        let mut position = self.status_position.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let journal = self.journal_since(location, *position);
        *position = journal.now;
        journal
    }

    /// What changed in the working tree of `location` after the position `since` (a `now` this call returned before),
    /// up to now: the paths, or None when the journal cannot say (the checkout is not fully watched, its watch could
    /// not hand over what the system queued within `DRAIN_TIMEOUT`, events were lost, or `since` is older than what the
    /// journal holds). The working tree's watch is drained first, so every change made before the call is in the
    /// answer. The paths at or before `since` are dropped: positions are asked in order.
    pub fn journal_since(&self, location: &RepositoryLocation, since: u64) -> sgd_core::WatchJournal {
        let current = self.current.lock().unwrap().clone();
        let drained = current.as_ref().is_some_and(|current| {
            same(&current.location, location) && current.tree && current.watch.drain(DRAIN_TIMEOUT)
        });
        let watching = drained && self.is_watching(location);
        let mut journal = self.journal();
        let now = self.sequence();
        let paths = (watching && since >= journal.floor && since <= now).then(|| {
            journal.paths.iter().filter(|(sequence, _)| *sequence > since).map(|(_, path)| path.clone()).collect()
        });
        if since <= now {
            journal.forget_until(since);
        }
        sgd_core::WatchJournal { since, now, paths }
    }

    /// Moves on with every counted event, lost event and app write.
    pub fn sequence(&self) -> u64 {
        self.sequence.load(Ordering::SeqCst)
    }

    /// The platform offers a watcher (without one every activation reads the status).
    pub fn has_watcher(&self) -> bool {
        self.watcher.is_some()
    }

    /// Every root of `location` is watched, so an unchanged `sequence` means no change.
    pub fn is_watching(&self, location: &RepositoryLocation) -> bool {
        self.current
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|current| current.is_running() && same(&current.location, location))
    }

    /// Watches `location` (the previous checkout's watches stop). The watches start on a worker; until all of them
    /// run, `is_watching` is false. Watching the same checkout again keeps the running watches.
    pub fn watch(self: &Arc<Self>, location: &RepositoryLocation) {
        if self.watcher.is_none() {
            return;
        }
        if self.current.lock().unwrap().as_ref().is_some_and(|current| same(&current.location, location)) {
            return;
        }
        self.stop();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        // the new checkout's journal starts once its watches run (see `start`)
        let this = self.clone();
        let location = location.clone();
        let started =
            std::thread::Builder::new().name("checkout-watch".into()).spawn(move || this.start(location, generation));
        if let Err(error) = started {
            log::warn!("could not start the checkout watch: {error}");
        }
    }

    /// The checkout was closed: nothing is watched.
    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let previous = self.current.lock().unwrap().take();
        self.folders().clear();
        self.bump();
        let mut journal = self.journal();
        let now = self.sequence();
        journal.clear_from(now);
        drop(journal);
        drop(previous);
    }

    /// The app is about to write (or wrote): the checkout counts as changed.
    pub fn mark_changed(&self) {
        self.bump();
    }

    /// The `sequence` of the last counted event at or below `folder` (a folder of the working tree), or of the moment
    /// the folder was first asked about (it is followed from then on); None when nothing is watched. Equal answers
    /// mean no change below the folder in between.
    pub fn sequence_under(&self, folder: &Path) -> Option<u64> {
        if !self.current.lock().unwrap().as_ref().is_some_and(|current| current.is_running()) {
            return None;
        }
        let key = full(&folder.to_string_lossy());
        let sequence = self.sequence();
        Some(*self.folders().entry(key).or_insert(sequence))
    }

    fn start(self: Arc<Self>, location: RepositoryLocation, generation: u64) {
        let Some(watcher) = self.watcher.clone() else { return };
        let failed = Arc::new(AtomicBool::new(false));
        let roots = Self::roots(&location);
        let mut folders: Vec<(PathBuf, ChangedCallback)> = Vec::new();
        for root in &roots {
            let weak = Arc::downgrade(&self);
            let event_root = root.clone();
            let failed = failed.clone();
            let callback: ChangedCallback = Box::new(move |path: Option<&Path>| {
                if let Some(this) = weak.upgrade() {
                    let path = path.map(|path| path.to_string_lossy().into_owned());
                    // A panic here would end the platform's watcher thread without a word. It is counted as lost events
                    // and the checkout stops claiming to be watched.
                    let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        this.on_event(&event_root, path.as_deref())
                    }));
                    if handled.is_err() {
                        log::error!(
                            "the checkout watch failed while it handled an event; it no longer counts as watched"
                        );
                        failed.store(true, Ordering::SeqCst);
                        this.bump();
                    }
                }
            });
            folders.push((PathBuf::from(&root.folder), callback));
        }
        let (watch, results) = watcher.watch_all(folders);
        let mut complete = results.len() == roots.len();
        let mut tree = false;
        for (root, result) in roots.iter().zip(results) {
            match result {
                Ok(()) => tree |= root.working_tree,
                Err(error) => {
                    log::info!("not watching {}: {error:#}", root.folder);
                    complete = false;
                }
            }
        }
        let watched = Arc::new(Watched { location, watch, tree, complete, failed });
        let mut current = self.current.lock().unwrap();
        // A newer watch or stop came first: these watches are not needed (dropped here).
        if generation == self.generation.load(Ordering::SeqCst) {
            // The journal answers from here on: a change before the watches ran raised no event. The step makes every
            // position handed out before this one older than what the journal holds, so no status read then is
            // trusted with it.
            let mut journal = self.journal();
            self.bump();
            let now = self.sequence();
            journal.clear_from(now);
            drop(journal);
            *current = Some(watched);
        }
    }

    /// The working tree (without its `.git` folder), the common Git directory, and the checkout's Git directory when
    /// it is not inside the common one; each with the paths below it that do not count.
    pub fn roots(location: &RepositoryLocation) -> Vec<Root> {
        let below = |folder: &str| format!("{folder}{MAIN_SEPARATOR}");
        let join = |folder: &str, name: &str| format!("{folder}{MAIN_SEPARATOR}{name}");
        let own_files =
            |git: &str| vec![join(git, "index"), join(git, "index.lock"), join(git, "fsmonitor--daemon.ipc")];
        let common = full(&location.common_directory.to_string_lossy());
        let git = full(&location.git_directory.to_string_lossy());
        let git_inside_common = PathKeys::equals(&git, &common) || PathKeys::starts_with(&git, &below(&common));
        let mut roots = Vec::new();
        if let Some(worktree) = &location.worktree_path {
            let tree = full(&worktree.to_string_lossy());
            roots.push(Root {
                ignored_folders: vec![below(&join(&tree, ".git"))],
                ignored_files: vec![join(&tree, ".git")],
                folder: tree,
                working_tree: true,
            });
        }
        let mut ignored = vec![below(&join(&common, "objects")), below(&join(&common, "fsmonitor--daemon"))];
        if git_inside_common {
            ignored.push(below(&join(&git, "fsmonitor--daemon")));
        }
        roots.push(Root {
            ignored_folders: ignored,
            ignored_files: if git_inside_common { own_files(&git) } else { Vec::new() },
            folder: common,
            working_tree: false,
        });
        if !git_inside_common {
            roots.push(Root {
                ignored_folders: vec![below(&join(&git, "fsmonitor--daemon"))],
                ignored_files: own_files(&git),
                folder: git,
                working_tree: false,
            });
        }
        roots
    }

    /// One event from the platform watcher of `root` (None: events were lost).
    pub fn on_event(&self, root: &Root, path: Option<&str>) {
        #[cfg(test)]
        if tests::PANIC_ON_EVENT.load(Ordering::SeqCst) {
            panic!("a test makes the handling of an event fail");
        }
        if !root.working_tree
            && let Some(told) = self.packs_change.get()
            && let Some(objects) = path.and_then(|path| packs_changed_by(Path::new(path)))
        {
            told(&objects);
        }
        if let Some(path) = path
            && root.ignores(path)
        {
            return;
        }
        let sequence = if root.working_tree {
            let mut journal = self.journal();
            let sequence = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
            journal.record(sequence, path.map(|path| relative(&root.folder, path)));
            sequence
        } else {
            self.sequence.fetch_add(1, Ordering::SeqCst) + 1
        };
        let mut folders = self.folders();
        for (folder, value) in folders.iter_mut() {
            let below = path.is_none_or(|path| {
                PathKeys::equals(path, folder) || PathKeys::starts_with(path, &format!("{folder}{MAIN_SEPARATOR}"))
            });
            if below {
                *value = sequence;
            }
        }
    }

    fn bump(&self) {
        self.sequence.fetch_add(1, Ordering::SeqCst);
    }

    /// The followed folders, also after a thread that held them panicked (the UI thread reads them: a poisoned lock
    /// must not end the app).
    fn folders(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.folders.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The journal, also after a thread that held it panicked (as `folders`).
    fn journal(&self) -> std::sync::MutexGuard<'_, Journal> {
        self.journal.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// `path` (spelled from the watched `folder`) relative to it, with `/` between names.
fn relative(folder: &str, path: &str) -> String {
    let rest = path.get(folder.len()..).filter(|_| path.starts_with(folder)).unwrap_or(path);
    rest.trim_start_matches(['/', '\\']).replace('\\', "/")
}

impl Drop for CheckoutWatch {
    fn drop(&mut self) {
        self.current.get_mut().unwrap().take();
    }
}

fn same(left: &RepositoryLocation, right: &RepositoryLocation) -> bool {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    PathKeys::same(Some(&text(&left.git_directory)), Some(&text(&right.git_directory)))
        && match (&left.worktree_path, &right.worktree_path) {
            (Some(a), Some(b)) => PathKeys::same(Some(&text(a)), Some(&text(b))),
            (None, None) => true,
            _ => false,
        }
}

/// `Path.TrimEndingDirectorySeparator(Path.GetFullPath(folder))`.
fn full(folder: &str) -> String {
    let absolute = std::path::absolute(folder).map(|p| p.to_string_lossy().into_owned()).unwrap_or(folder.to_string());
    PathKeys::normalize(&absolute)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    pub(super) static PANIC_ON_EVENT: AtomicBool = AtomicBool::new(false);

    #[derive(Default)]
    struct Fake {
        callbacks: Mutex<Vec<crate::platform::ChangedCallback>>,
        /// While set, a watch does not start (it waits).
        hold: AtomicBool,
    }

    struct Shared(Arc<Fake>);

    impl FileWatcher for Shared {
        fn watch(&self, _: &Path, changed: crate::platform::ChangedCallback) -> anyhow::Result<WatchHandle> {
            while self.0.hold.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            self.0.callbacks.lock().unwrap().push(changed);
            Ok(Box::new(Drains))
        }
    }

    /// The fake's events are delivered as they are made: nothing is ever queued.
    struct Drains;

    impl crate::platform::Watching for Drains {
        fn drain(&self, _: std::time::Duration) -> bool {
            true
        }
    }

    /// L3 of the review of the guards: a panic while an event is handled ended the watcher thread, and window activation
    /// went on skipping the refresh as "unchanged". The checkout is not "watched" after it.
    #[test]
    fn a_panic_while_an_event_is_handled_ends_the_claim_that_the_checkout_is_watched() {
        let root = std::env::temp_dir().join("sgd-watch-panic").join("repo");
        let git = root.join(".git");
        let location = RepositoryLocation {
            common_directory: git.clone(),
            git_directory: git,
            worktree_path: Some(root.clone()),
            is_bare: false,
        };
        let fake = Arc::new(Fake::default());
        let watch = CheckoutWatch::new(Some(Arc::new(Shared(fake.clone()))));
        watch.watch(&location);
        let started = std::time::Instant::now();
        while !watch.is_watching(&location) {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "the watches never started");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let before = watch.sequence();
        PANIC_ON_EVENT.store(true, Ordering::SeqCst);
        (fake.callbacks.lock().unwrap()[0])(Some(&root.join("a.txt")));
        PANIC_ON_EVENT.store(false, Ordering::SeqCst);
        assert!(!watch.is_watching(&location), "a failed watch is still claimed to be complete");
        assert!(watch.sequence_under(&root).is_none());
        assert!(watch.sequence() > before, "the failure counts as a change");
    }

    /// What announces that packs are replaced is told, though it does not count as a change of the checkout.
    #[test]
    fn a_change_of_packs_is_told_and_does_not_count() {
        let fake = Arc::new(Fake::default());
        let root = std::env::temp_dir().join("sgd-watch-packs").join("repo");
        let (watch, location) = started(&fake, &root);
        let told = Arc::new(Mutex::new(Vec::new()));
        watch.on_packs_change({
            let told = told.clone();
            move |objects| told.lock().unwrap().push(objects.to_path_buf())
        });
        let git = location.common_directory.clone();
        let event = |path: PathBuf| {
            (fake.callbacks.lock().unwrap()[1])(Some(&path));
            std::mem::take(&mut *told.lock().unwrap())
        };
        let before = watch.sequence();
        let objects = git.join("objects");
        for path in
            ["pack", "pack/pack-1.idx", "pack/multi-pack-index.lock", "info/commit-graph.lock", "maintenance.lock"]
        {
            assert_eq!(event(objects.join(path)), std::slice::from_ref(&objects), "{path}");
        }
        for path in ["12/3456", "objects", "tmp_obj_1"] {
            assert!(event(objects.join(path)).is_empty(), "{path}");
        }
        assert_eq!(watch.sequence(), before, "no change of the checkout");
        assert_eq!(event(git.join("gc.pid.lock")), [objects]);
        let inner = git.join("modules").join("library").join("objects");
        assert_eq!(event(inner.join("pack").join("pack-2.pack")), [inner]);
        for path in ["refs/heads/pack", "info/exclude", "HEAD"] {
            assert!(event(git.join(path)).is_empty(), "{path}");
        }
        (fake.callbacks.lock().unwrap()[0])(Some(&root.join("objects").join("pack").join("a")));
        assert!(told.lock().unwrap().is_empty(), "a folder of the working tree");
    }

    fn started(fake: &Arc<Fake>, root: &Path) -> (Arc<CheckoutWatch>, RepositoryLocation) {
        let git = root.join(".git");
        let location = RepositoryLocation {
            common_directory: git.clone(),
            git_directory: git,
            worktree_path: Some(root.to_path_buf()),
            is_bare: false,
        };
        let watch = CheckoutWatch::new(Some(Arc::new(Shared(fake.clone()))));
        watch.watch(&location);
        let started = std::time::Instant::now();
        while !watch.is_watching(&location) {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "the watches never started");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        (watch, location)
    }

    /// The journal hands over the working tree's paths since a position, relative and with `/`, and nothing of the Git
    /// directory; a lost event, or a position it no longer holds, is None (a full scan).
    #[test]
    fn the_journal_gives_the_working_trees_paths_since_a_position() {
        let root = std::env::temp_dir().join("sgd-watch-journal").join("repo");
        let fake = Arc::new(Fake::default());
        let (watch, location) = started(&fake, &root);
        let tree = |name: &str| full(&root.to_string_lossy()) + &format!("{MAIN_SEPARATOR}{name}");
        let first = watch.journal_since(&location, watch.sequence());
        assert_eq!(first.paths, Some(Vec::new()));
        (fake.callbacks.lock().unwrap()[0])(Some(Path::new(&tree("a.txt"))));
        (fake.callbacks.lock().unwrap()[0])(Some(Path::new(&tree(&format!("sub{MAIN_SEPARATOR}b.txt")))));
        (fake.callbacks.lock().unwrap()[1])(Some(&root.join(".git").join("HEAD")));
        let second = watch.journal_since(&location, first.now);
        assert_eq!(second.paths, Some(vec!["a.txt".to_string(), "sub/b.txt".to_string()]));
        assert!(second.now > first.now);
        let third = watch.journal_since(&location, second.now);
        assert_eq!(third.paths, Some(Vec::new()), "what was read is not handed over again");
        // an older position than the journal holds, and lost events
        assert_eq!(watch.journal_since(&location, first.now).paths, None);
        (fake.callbacks.lock().unwrap()[0])(Some(Path::new(&tree("c.txt"))));
        (fake.callbacks.lock().unwrap()[0])(None);
        (fake.callbacks.lock().unwrap()[0])(Some(Path::new(&tree("d.txt"))));
        let lost = watch.journal_since(&location, third.now);
        assert_eq!(lost.paths, None, "events were lost after the position");
        (fake.callbacks.lock().unwrap()[0])(Some(Path::new(&tree("e.txt"))));
        assert_eq!(watch.journal_since(&location, lost.now).paths, Some(vec!["e.txt".to_string()]));
        // the checkout closed: nothing is vouched for
        let before = watch.sequence();
        watch.stop();
        assert_eq!(watch.journal_since(&location, before).paths, None);
    }

    /// A status read while the watches were starting (the open's first read) is not trusted with the journal: a change
    /// made then raised no event. The read after it is full too, and from then on the journal answers.
    #[test]
    fn a_status_read_before_the_watches_ran_is_not_trusted_with_the_journal() {
        let root = std::env::temp_dir().join("sgd-watch-early").join("repo");
        let git = root.join(".git");
        let location = RepositoryLocation {
            common_directory: git.clone(),
            git_directory: git,
            worktree_path: Some(root.clone()),
            is_bare: false,
        };
        let fake = Arc::new(Fake::default());
        let watch = CheckoutWatch::new(Some(Arc::new(Shared(fake.clone()))));
        fake.hold.store(true, Ordering::SeqCst);
        watch.watch(&location);
        let early = watch.journal_for_status(&location);
        assert_eq!(early.paths, None, "nothing is watched yet");
        fake.hold.store(false, Ordering::SeqCst);
        let started = std::time::Instant::now();
        while !watch.is_watching(&location) {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "the watches never started");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let next = watch.journal_for_status(&location);
        assert_eq!(next.since, early.now);
        assert_eq!(next.paths, None, "a change made while the watches started raised no event");
        let tree = full(&root.to_string_lossy()) + &format!("{MAIN_SEPARATOR}a.txt");
        (fake.callbacks.lock().unwrap()[0])(Some(Path::new(&tree)));
        let after = watch.journal_for_status(&location);
        assert_eq!(after.since, next.now);
        assert_eq!(after.paths, Some(vec!["a.txt".to_string()]));
        assert_eq!(watch.journal_for_status(&location).paths, Some(Vec::new()));
    }

    /// More paths than the journal holds: it answers only for positions after the one where it filled up.
    #[test]
    fn a_full_journal_answers_only_for_later_positions() {
        let mut journal = Journal::default();
        for sequence in 1..=JOURNAL_PATHS as u64 {
            journal.record(sequence, Some(format!("f{sequence}")));
        }
        assert_eq!(journal.floor, 0);
        journal.record(JOURNAL_PATHS as u64 + 1, Some("one too many".to_string()));
        assert_eq!(journal.floor, JOURNAL_PATHS as u64 + 1);
        assert!(journal.paths.is_empty() && journal.bytes == 0);
        let mut journal = Journal::default();
        journal.record(1, Some("x".repeat(JOURNAL_BYTES)));
        journal.record(2, Some("y".to_string()));
        assert_eq!(journal.floor, 2, "the bytes bound");
        assert_eq!(relative(r"C:\w", r"C:\w\a\b.txt"), "a/b.txt");
        assert_eq!(relative("/w", "/w/a/b.txt"), "a/b.txt");
    }

    /// I3 of the recheck: a panic of the handler while it holds the followed folders poisoned the lock, and the UI
    /// thread unwrapped it later.
    #[test]
    fn a_poisoned_folder_lock_does_not_end_the_ui_thread() {
        let root = std::env::temp_dir().join("sgd-watch-poison").join("repo");
        let git = root.join(".git");
        let location = RepositoryLocation {
            common_directory: git.clone(),
            git_directory: git,
            worktree_path: Some(root.clone()),
            is_bare: false,
        };
        let fake = Arc::new(Fake::default());
        let watch = CheckoutWatch::new(Some(Arc::new(Shared(fake))));
        watch.watch(&location);
        let started = std::time::Instant::now();
        while !watch.is_watching(&location) {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "the watches never started");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let held = watch.clone();
        let _ = std::thread::spawn(move || {
            let _folders = held.folders.lock().unwrap();
            panic!("the handler dies while it holds the folders");
        })
        .join();
        assert!(watch.folders.is_poisoned());
        assert!(watch.sequence_under(&root).is_some());
        watch.stop();
    }
}
