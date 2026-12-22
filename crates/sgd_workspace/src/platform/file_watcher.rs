//! Port of `IFileWatcher` in `Platform/PlatformAdapters.cs`.
//!
//! A recursive watch of one folder, or of a checkout's folders under one handle (`watch_all`). The platform implements
//! it (`sgd_app`: `ReadDirectoryChangesW` on Windows, one thread for all the folders); the checkout watch
//! (`workflow::CheckoutWatch`) is its only user. Events arrive on the watcher's own threads.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Called for every change below the watched folder with the changed path (spelled from the watched folder's own
/// spelling), or with None when events were lost (a buffer overflow, a watcher failure).
pub type ChangedCallback = Box<dyn Fn(Option<&Path>) + Send + Sync>;

/// A running watch; dropping it stops the watch (C#: the returned `IDisposable`).
pub type WatchHandle = Box<dyn Watching>;

/// What a running watch offers besides stopping when it is dropped.
pub trait Watching: Send + Sync {
    /// Hands every change the system has already queued for this watch to its callback, then returns true; false when
    /// the watch cannot promise that within `timeout` (the default: a watch without a drain). A change made before
    /// the call is then known to the callback, so a status that trusts the watch sees it (design note `speedup-native`,
    /// 3.4).
    fn drain(&self, _timeout: std::time::Duration) -> bool {
        false
    }

    /// Whether everything the watch began with is still watched. False once a folder can no longer be followed (it went
    /// away, its read failed): no events then no longer means no change.
    fn is_whole(&self) -> bool {
        true
    }
}

/// A handle with nothing to stop and no drain (tests).
impl Watching for () {}

/// C#: `IFileWatcher`.
pub trait FileWatcher: Send + Sync {
    /// Watches `folder` and everything below it: every change made after the call returned is reported. An error means
    /// the folder is not watched (the checkout then counts as possibly changed on every activation).
    fn watch(&self, folder: &Path, changed: ChangedCallback) -> anyhow::Result<WatchHandle>;

    /// Watches each folder with its own callback, all under one handle: dropping it stops them all, and its drain
    /// covers them all. The list says, in order, whether each folder is watched (an error: it is not; the others still
    /// are). The default watches each folder with `watch` and drains them in turn; a platform may serve them all from
    /// one thread (Windows: design note `speedup-native`, decision 3).
    fn watch_all(&self, folders: Vec<(PathBuf, ChangedCallback)>) -> (WatchHandle, Vec<anyhow::Result<()>>) {
        let mut watches = Vec::new();
        let results = folders
            .into_iter()
            .map(|(folder, changed)| self.watch(&folder, changed).map(|w| watches.push(w)))
            .collect();
        (Box::new(WatchGroup(watches)), results)
    }
}

/// Several watches under one handle (`FileWatcher::watch_all`'s default): dropping it stops them all; its drain drains
/// each in turn within the one timeout, and answers true only when every one did.
pub struct WatchGroup(pub Vec<WatchHandle>);

impl Watching for WatchGroup {
    fn drain(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        self.0.iter().all(|watch| watch.drain(deadline.saturating_duration_since(Instant::now())))
    }

    fn is_whole(&self) -> bool {
        self.0.iter().all(|watch| watch.is_whole())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails for folders named `missing`; its watches drain when `drains`.
    struct Fake {
        drains: bool,
    }

    struct Drains(bool);

    impl Watching for Drains {
        fn drain(&self, _: Duration) -> bool {
            self.0
        }
    }

    impl FileWatcher for Fake {
        fn watch(&self, folder: &Path, _: ChangedCallback) -> anyhow::Result<WatchHandle> {
            anyhow::ensure!(!folder.ends_with("missing"), "The folder cannot be watched.");
            Ok(Box::new(Drains(self.drains)))
        }
    }

    #[test]
    fn the_default_watches_each_folder_and_drains_only_when_every_watch_does() {
        let folders = || -> Vec<(PathBuf, ChangedCallback)> {
            ["tree", "missing", "git"]
                .into_iter()
                .map(|name| (PathBuf::from(name), Box::new(|_: Option<&Path>| {}) as ChangedCallback))
                .collect()
        };
        for drains in [true, false] {
            let (watch, results) = Fake { drains }.watch_all(folders());
            let watched: Vec<bool> = results.iter().map(Result::is_ok).collect();
            assert_eq!(watched, [true, false, true]);
            assert_eq!(watch.drain(Duration::from_millis(10)), drains);
        }
    }
}
