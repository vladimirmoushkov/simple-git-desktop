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
//! Deviation: the watches start on a thread of their own (C#: `Task.Run`).

use std::collections::HashMap;
use std::path::{MAIN_SEPARATOR, Path};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sgd_core::RepositoryLocation;

use crate::platform::{FileWatcher, WatchHandle};
use crate::settings::PathKeys;

/// One watched folder and the paths below it whose events do not count (folders end with a separator).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub folder: String,
    pub ignored_folders: Vec<String>,
    pub ignored_files: Vec<String>,
}

impl Root {
    pub fn ignores(&self, path: &str) -> bool {
        self.ignored_folders.iter().any(|folder| PathKeys::starts_with(path, folder))
            || self.ignored_files.iter().any(|file| PathKeys::equals(path, file))
    }
}

struct Watched {
    location: RepositoryLocation,
    _watches: Vec<WatchHandle>,
    complete: bool,
    /// An event handler panicked: the platform's watcher thread would have ended with it, and the signal can no longer
    /// be trusted, so the checkout is not "watched" any more (every activation reads the status again).
    failed: Arc<AtomicBool>,
}

/// C#: `CheckoutWatch`.
pub struct CheckoutWatch {
    watcher: Option<Arc<dyn FileWatcher>>,
    current: Mutex<Option<Arc<Watched>>>,
    folders: Mutex<HashMap<String, u64>>,
    sequence: AtomicU64,
    generation: AtomicU64,
}

impl CheckoutWatch {
    pub fn new(watcher: Option<Arc<dyn FileWatcher>>) -> Arc<Self> {
        Arc::new(CheckoutWatch {
            watcher,
            current: Mutex::new(None),
            folders: Mutex::new(HashMap::new()),
            sequence: AtomicU64::new(0),
            generation: AtomicU64::new(0),
        })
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
        self.current.lock().unwrap().as_ref().is_some_and(|current| {
            current.complete && !current.failed.load(Ordering::SeqCst) && same(&current.location, location)
        })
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
        if !self
            .current
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|current| current.complete && !current.failed.load(Ordering::SeqCst))
        {
            return None;
        }
        let key = full(&folder.to_string_lossy());
        let sequence = self.sequence();
        Some(*self.folders().entry(key).or_insert(sequence))
    }

    fn start(self: Arc<Self>, location: RepositoryLocation, generation: u64) {
        let Some(watcher) = self.watcher.clone() else { return };
        let mut watches = Vec::new();
        let mut complete = true;
        let failed = Arc::new(AtomicBool::new(false));
        for root in Self::roots(&location) {
            let weak = Arc::downgrade(&self);
            let event_root = root.clone();
            let failed = failed.clone();
            let callback = Box::new(move |path: Option<&Path>| {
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
            match watcher.watch(Path::new(&root.folder), callback) {
                Ok(handle) => watches.push(handle),
                Err(error) => {
                    log::info!("not watching {}: {error:#}", root.folder);
                    complete = false;
                }
            }
        }
        let watched = Arc::new(Watched { location, _watches: watches, complete, failed });
        let mut current = self.current.lock().unwrap();
        // A newer watch or stop came first: these watches are not needed (dropped here).
        if generation == self.generation.load(Ordering::SeqCst) {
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
        });
        if !git_inside_common {
            roots.push(Root {
                ignored_folders: vec![below(&join(&git, "fsmonitor--daemon"))],
                ignored_files: own_files(&git),
                folder: git,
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
        if let Some(path) = path
            && root.ignores(path)
        {
            return;
        }
        let sequence = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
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
    }

    struct Shared(Arc<Fake>);

    impl FileWatcher for Shared {
        fn watch(&self, _: &Path, changed: crate::platform::ChangedCallback) -> anyhow::Result<WatchHandle> {
            self.0.callbacks.lock().unwrap().push(changed);
            Ok(Box::new(()))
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
