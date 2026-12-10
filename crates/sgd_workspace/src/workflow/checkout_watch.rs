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
use std::sync::atomic::{AtomicU64, Ordering};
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
        self.current
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|current| current.complete && same(&current.location, location))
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
        self.folders.lock().unwrap().clear();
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
        if !self.current.lock().unwrap().as_ref().is_some_and(|current| current.complete) {
            return None;
        }
        let key = full(&folder.to_string_lossy());
        let sequence = self.sequence();
        Some(*self.folders.lock().unwrap().entry(key).or_insert(sequence))
    }

    fn start(self: Arc<Self>, location: RepositoryLocation, generation: u64) {
        let Some(watcher) = self.watcher.clone() else { return };
        let mut watches = Vec::new();
        let mut complete = true;
        for root in Self::roots(&location) {
            let weak = Arc::downgrade(&self);
            let event_root = root.clone();
            let callback = Box::new(move |path: Option<&Path>| {
                if let Some(this) = weak.upgrade() {
                    let path = path.map(|path| path.to_string_lossy().into_owned());
                    this.on_event(&event_root, path.as_deref());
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
        let watched = Arc::new(Watched { location, _watches: watches, complete });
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
        if let Some(path) = path
            && root.ignores(path)
        {
            return;
        }
        let sequence = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        let mut folders = self.folders.lock().unwrap();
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
