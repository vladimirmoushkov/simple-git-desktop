//! Port of `Workflow/StartupRead.cs`.
//!
//! The first checkout's open and status read, started before the UI framework initializes, so the Git work overlaps
//! platform setup and the first layout instead of following them. It reads exactly what `WorkspaceController::open`
//! reads first (the repository location, the status); the controller adopts it once, for the same path, and otherwise
//! ignores it. Nothing here touches the UI.
//!
//! Without a path the checkout is the first one of the list that still exists (`first_remembered`). Whether a folder
//! exists is asked on the read's own thread, because a network drive that sleeps answers late: the window opens
//! meanwhile, and `remembered` tells it when the answer is there.
//!
//! Deviations: the read itself is Core's (`sgd_core::start_read`, a thread of its own), and the controller adopts its
//! Git client.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Result;
use futures::channel::oneshot;
use sgd_core::StartupResult;

use crate::settings::{PathKeys, RecentRepository};

/// C#: `StartupRead`.
pub struct StartupRead {
    search: Arc<Mutex<Search>>,
    taken: AtomicBool,
}

/// Which checkout is read: known at once for a path of the command line, looked for among the remembered ones.
enum Search {
    /// With the one who waits for the answer (`remembered`).
    Looking(Option<oneshot::Sender<Option<PathBuf>>>),
    Done(Option<(PathBuf, sgd_core::StartupRead)>),
}

/// The remembered checkout to open at the start.
pub enum Remembered {
    /// None of the list exists any more.
    Nothing,
    Found(PathBuf),
    /// The folders have not answered yet; the receiver gets the answer.
    Looking(oneshot::Receiver<Option<PathBuf>>),
}

impl StartupRead {
    /// Starts the read on a thread of its own, on the app's Git (the one the controller keeps, so the session adopts
    /// the same instance). `path` is the checkout given on the command line.
    pub fn start(path: &Path, git: sgd_core::Git) -> StartupRead {
        let target = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let read = sgd_core::start_read(target.clone(), git);
        StartupRead::over(Search::Done(Some((target, read))))
    }

    /// Starts the read of the first checkout in the list (or its main checkout) that still exists, asked on a thread
    /// of its own. None when the list is empty. C#: `FirstExistingRecent`.
    pub fn first_remembered(recent: &[RecentRepository], git: sgd_core::Git) -> Option<StartupRead> {
        let folders: Vec<PathBuf> = recent
            .iter()
            .flat_map(|entry| [&entry.checkout_path, &entry.main_path])
            .filter(|folder| !folder.is_empty())
            .map(PathBuf::from)
            .collect();
        if folders.is_empty() {
            return None;
        }
        let (startup, finder) = StartupRead::looking(git);
        std::thread::Builder::new()
            .name("sgd-startup-search".into())
            .spawn(move || finder.found(folders.into_iter().find(|folder| folder.is_dir())))
            .ok()?;
        Some(startup)
    }

    /// A read that waits to hear which checkout it is about. (Tests answer in the thread's place.)
    #[doc(hidden)]
    pub fn looking(git: sgd_core::Git) -> (StartupRead, Finder) {
        let startup = StartupRead::over(Search::Looking(None));
        let finder = Finder { search: startup.search.clone(), git };
        (startup, finder)
    }

    fn over(search: Search) -> StartupRead {
        StartupRead { search: Arc::new(Mutex::new(search)), taken: AtomicBool::new(false) }
    }

    /// What the search among the remembered checkouts found, or how to hear of it. One caller waits.
    pub fn remembered(&self) -> Remembered {
        match &mut *lock(&self.search) {
            Search::Done(None) => Remembered::Nothing,
            Search::Done(Some((target, _))) => Remembered::Found(target.clone()),
            Search::Looking(waiting) => {
                let (tell, told) = oneshot::channel();
                *waiting = Some(tell);
                Remembered::Looking(told)
            }
        }
    }

    /// The read finished (for the bench's phases).
    pub fn is_ready(&self) -> bool {
        match &*lock(&self.search) {
            Search::Looking(_) => false,
            Search::Done(None) => true,
            Search::Done(Some((_, read))) => read.is_ready(),
        }
    }

    /// The startup read for `full_path`, once: a later open of the same path (a refresh, a reopen) reads again. None
    /// when it was taken already or the path differs, and while the checkout is still looked for: somebody who opens
    /// another one meanwhile does not wait for a drive. Blocks until the read finishes: call it on a worker. A failure
    /// is the failure the open itself would have met: the caller reports it as such.
    pub fn take(&self, full_path: &Path) -> Option<Result<StartupResult>> {
        if self.taken.swap(true, Ordering::SeqCst) {
            return None;
        }
        let read = match &*lock(&self.search) {
            Search::Done(Some((target, read)))
                if PathKeys::same(Some(&target.to_string_lossy()), Some(&full_path.to_string_lossy())) =>
            {
                read.clone()
            }
            _ => return None,
        };
        read.wait()
    }
}

/// Tells a `StartupRead` which checkout was found. Dropped without an answer, it says that there is none.
#[doc(hidden)]
pub struct Finder {
    search: Arc<Mutex<Search>>,
    git: sgd_core::Git,
}

impl Finder {
    pub fn found(self, target: Option<PathBuf>) {
        self.answer(target);
    }

    fn answer(&self, target: Option<PathBuf>) {
        // The read starts before anybody hears of the checkout: the open that follows adopts it.
        let read = target.map(|target| (target.clone(), sgd_core::start_read(target, self.git.clone())));
        let found = read.as_ref().map(|(target, _)| target.clone());
        let before = std::mem::replace(&mut *lock(&self.search), Search::Done(read));
        if let Search::Looking(Some(waiting)) = before {
            let _ = waiting.send(found);
        }
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        let unanswered = matches!(&*lock(&self.search), Search::Looking(_));
        if unanswered {
            self.answer(None);
        }
    }
}

fn lock(search: &Mutex<Search>) -> std::sync::MutexGuard<'_, Search> {
    search.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(checkout: &Path, main: &Path) -> RecentRepository {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        RecentRepository::new(text(&main.join(".git")), text(main), text(checkout), None)
    }

    fn first(recent: &[RecentRepository]) -> Option<PathBuf> {
        let startup = StartupRead::first_remembered(recent, sgd_core::Git::native(vec![])).expect("a list to look in");
        match startup.remembered() {
            Remembered::Nothing => None,
            Remembered::Found(target) => Some(target),
            Remembered::Looking(told) => futures::executor::block_on(told).expect("an answer"),
        }
    }

    #[test]
    fn the_first_remembered_checkout_that_exists_is_read_and_else_its_main_checkout() {
        let root = tempfile::tempdir().unwrap();
        let folder = |name: &str| root.path().join(name);
        for name in ["main", "other", "linked"] {
            std::fs::create_dir(folder(name)).unwrap();
        }
        std::fs::write(folder("file"), "").unwrap();
        let (main, other, linked, gone, file) =
            (folder("main"), folder("other"), folder("linked"), folder("gone"), folder("file"));

        assert_eq!(first(&[entry(&linked, &main), entry(&other, &other)]), Some(linked.clone()));
        assert_eq!(first(&[entry(&gone, &main), entry(&other, &other)]), Some(main), "its worktree is gone");
        assert_eq!(first(&[entry(&gone, &gone), entry(&file, &file), entry(&other, &other)]), Some(other));
        assert_eq!(first(&[entry(&gone, &gone)]), None, "nothing is left of the list");
        assert!(StartupRead::first_remembered(&[], sgd_core::Git::native(vec![])).is_none(), "an empty list");
    }

    #[test]
    fn another_checkout_does_not_wait_for_the_search() {
        let root = tempfile::tempdir().unwrap();
        let (startup, finder) = StartupRead::looking(sgd_core::Git::native(vec![]));
        assert!(startup.take(root.path()).is_none(), "somebody opened this one while a drive was asked");
        assert!(!startup.is_ready());
        finder.found(Some(root.path().to_path_buf()));
        assert!(startup.take(root.path()).is_none(), "only the first open adopts it");
    }

    #[test]
    fn a_search_that_ends_without_an_answer_found_nothing() {
        let (startup, finder) = StartupRead::looking(sgd_core::Git::native(vec![]));
        let Remembered::Looking(told) = startup.remembered() else { panic!("it has not answered") };
        drop(finder);
        assert_eq!(futures::executor::block_on(told).expect("an answer"), None);
        assert!(matches!(startup.remembered(), Remembered::Nothing));
    }
}
