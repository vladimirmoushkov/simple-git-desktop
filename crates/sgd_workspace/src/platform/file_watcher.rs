//! Port of `IFileWatcher` in `Platform/PlatformAdapters.cs`.
//!
//! A recursive watch of one folder. The platform implements it (`sgd_app`: `ReadDirectoryChangesW` on Windows); the
//! checkout watch (`workflow::CheckoutWatch`) is its only user. Events arrive on the watcher's own threads.

use std::path::Path;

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
}

/// A handle with nothing to stop and no drain (tests).
impl Watching for () {}

/// C#: `IFileWatcher`.
pub trait FileWatcher: Send + Sync {
    /// Watches `folder` and everything below it. An error means the folder is not watched (the checkout then counts
    /// as possibly changed on every activation).
    fn watch(&self, folder: &Path, changed: ChangedCallback) -> anyhow::Result<WatchHandle>;
}
