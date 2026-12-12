//! Port of `IFileWatcher` in `Platform/PlatformAdapters.cs`.
//!
//! A recursive watch of one folder. The platform implements it (`sgd_app`: `ReadDirectoryChangesW` on Windows); the
//! checkout watch (`workflow::CheckoutWatch`) is its only user. Events arrive on the watcher's own threads.

use std::path::Path;

/// Called for every change below the watched folder with the changed path (spelled from the watched folder's own
/// spelling), or with None when events were lost (a buffer overflow, a watcher failure).
pub type ChangedCallback = Box<dyn Fn(Option<&Path>) + Send + Sync>;

/// A running watch; dropping it stops the watch (C#: the returned `IDisposable`).
pub type WatchHandle = Box<dyn Send + Sync>;

/// C#: `IFileWatcher`.
pub trait FileWatcher: Send + Sync {
    /// Watches `folder` and everything below it. An error means the folder is not watched (the checkout then counts
    /// as possibly changed on every activation).
    fn watch(&self, folder: &Path, changed: ChangedCallback) -> anyhow::Result<WatchHandle>;
}
