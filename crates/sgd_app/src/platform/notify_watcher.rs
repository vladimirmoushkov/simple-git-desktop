//! The checkout watch's file watcher outside Windows: inotify on Linux, FSEvents on macOS, through the `notify` crate.
//! Port of `Desktop/Platform/FileSystemFileWatcher.cs`, which is .NET's `FileSystemWatcher` (inotify and FSEvents
//! underneath on those systems too; Windows has its own implementation in `file_watcher.rs`).
//!
//! What the C# watcher reports, and so this one: names, writes, sizes and attributes; not reads (no last-access
//! events). `notify` also reports opens and closes of files (inotify's `IN_OPEN` and `IN_CLOSE_NOWRITE`), and every
//! status read the app makes would be one: they are dropped here, or a refresh would cause the next one. A renamed
//! path reports both names. A queue overflow or a failure (inotify's watch limit) reports `None`: events were lost.
//!
//! Paths are spelled from the watched folder's own spelling (the `FileWatcher` contract): FSEvents names the real
//! path (`/private/var/...` for `/var/...`), so a path below the folder's resolved spelling is given the folder's.
//!
//! The module builds on every system (the tests run it on Windows too); only the non-Windows `FileWatcher` uses it.
#![cfg_attr(windows, allow(dead_code))]

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::anyhow;
use notify::event::{MetadataKind, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use sgd_workspace::platform::{ChangedCallback, WatchHandle};

/// Stops the watch when dropped.
struct Watch {
    /// `Mutex` only for `Sync`: the watcher is never used again.
    _watcher: Mutex<RecommendedWatcher>,
}

/// No drain yet (FSEvents needs a cookie file, inotify is not recursive): the status reads in full (design note
/// `speedup-native`, 3.4).
impl sgd_workspace::platform::Watching for Watch {}

/// Watches `folder` and everything below it (C#: `FileSystemFileWatcher.Watch`).
pub fn watch(folder: &Path, changed: ChangedCallback) -> anyhow::Result<WatchHandle> {
    let spelled = folder.to_path_buf();
    let resolved = std::fs::canonicalize(folder).ok();
    let mut watcher = notify::recommended_watcher({
        let spelled = spelled.clone();
        move |result: notify::Result<Event>| match result {
            Ok(event) => {
                for report in reports(&event, &spelled, resolved.as_deref()) {
                    changed(report.as_deref());
                }
            }
            // A failure (the watch limit, a lost handle): events are lost.
            Err(_) => changed(None),
        }
    })
    .map_err(|error| anyhow!("cannot watch {}: {error}", spelled.display()))?;
    watcher
        .watch(&spelled, RecursiveMode::Recursive)
        .map_err(|error| anyhow!("cannot watch {}: {error}", spelled.display()))?;
    Ok(Box::new(Watch { _watcher: Mutex::new(watcher) }))
}

/// What one event reports: a path for each path it names, `None` for lost events, nothing for reads.
fn reports(event: &Event, folder: &Path, resolved: Option<&Path>) -> Vec<Option<PathBuf>> {
    if event.need_rescan() {
        return vec![None];
    }
    match event.kind {
        EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime)) => return Vec::new(),
        _ => {}
    }
    if event.paths.is_empty() {
        return vec![None];
    }
    event.paths.iter().map(|path| Some(spelled_like(path, folder, resolved))).collect()
}

/// `path` as it is spelled below `folder`, when it was named below the folder's resolved spelling.
fn spelled_like(path: &Path, folder: &Path, resolved: Option<&Path>) -> PathBuf {
    if path.starts_with(folder) {
        return path.to_path_buf();
    }
    match resolved.and_then(|resolved| path.strip_prefix(resolved).ok()) {
        Some(rest) => folder.join(rest),
        None => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use notify::event::{AccessKind, AccessMode, CreateKind, Flag, RemoveKind, RenameMode};

    use super::*;

    fn event(kind: EventKind, paths: &[&str]) -> Event {
        paths.iter().fold(Event::new(kind), |event, path| event.add_path(PathBuf::from(path)))
    }

    fn only(reports: Vec<Option<PathBuf>>) -> Vec<String> {
        reports.into_iter().map(|path| path.map_or("lost".into(), |path| path.to_string_lossy().into_owned())).collect()
    }

    #[test]
    fn reads_are_not_changes() {
        let folder = Path::new("repo");
        for kind in [
            EventKind::Access(AccessKind::Open(AccessMode::Any)),
            EventKind::Access(AccessKind::Close(AccessMode::Read)),
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
            EventKind::Access(AccessKind::Any),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime)),
        ] {
            assert!(reports(&event(kind, &["repo/a.txt"]), folder, None).is_empty(), "{kind:?}");
        }
    }

    #[test]
    fn writes_creations_removals_and_attribute_changes_are_changes() {
        let folder = Path::new("repo");
        for kind in [
            EventKind::Create(CreateKind::File),
            EventKind::Remove(RemoveKind::Folder),
            EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Any)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::Permissions)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::WriteTime)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
        ] {
            assert_eq!(only(reports(&event(kind, &["repo/a.txt"]), folder, None)), ["repo/a.txt"], "{kind:?}");
        }
    }

    #[test]
    fn a_rename_reports_both_names() {
        let renamed = event(EventKind::Modify(ModifyKind::Name(RenameMode::Both)), &["repo/old.txt", "repo/new.txt"]);
        assert_eq!(only(reports(&renamed, Path::new("repo"), None)), ["repo/old.txt", "repo/new.txt"]);
    }

    #[test]
    fn lost_events_and_unnamed_events_are_reported_as_lost() {
        let folder = Path::new("repo");
        let overflow = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert_eq!(only(reports(&overflow, folder, None)), ["lost"]);
        assert_eq!(only(reports(&Event::new(EventKind::Any), folder, None)), ["lost"]);
    }

    #[test]
    fn a_path_named_below_the_resolved_folder_is_spelled_like_the_folder() {
        let folder = Path::new("/var/folders/x/repo");
        let resolved = Path::new("/private/var/folders/x/repo");
        let spelled = |path: &str| {
            let reported = reports(&event(EventKind::Create(CreateKind::File), &[path]), folder, Some(resolved));
            reported.into_iter().map(|path| path.expect("a path")).collect::<Vec<_>>()
        };
        // Compared as paths: Windows joins with its own separator.
        assert_eq!(spelled("/private/var/folders/x/repo/src/a.txt"), [PathBuf::from("/var/folders/x/repo/src/a.txt")]);
        assert_eq!(spelled("/var/folders/x/repo/b.txt"), [PathBuf::from("/var/folders/x/repo/b.txt")]);
        assert_eq!(spelled("/other/c.txt"), [PathBuf::from("/other/c.txt")]);
        assert_eq!(spelled("/private/var/folders/x/repo"), [PathBuf::from("/var/folders/x/repo")]);
    }

    /// Paths of the events seen so far, and a way to wait for one.
    struct Seen(Arc<Mutex<Vec<Option<PathBuf>>>>);

    impl Seen {
        fn new() -> (Seen, ChangedCallback) {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let sink = seen.clone();
            (Seen(seen), Box::new(move |path: Option<&Path>| sink.lock().unwrap().push(path.map(Path::to_path_buf))))
        }

        fn count(&self) -> usize {
            self.0.lock().unwrap().len()
        }

        fn has(&self, name: &str) -> bool {
            self.0.lock().unwrap().iter().flatten().any(|path| path.ends_with(name))
        }

        /// Waits (generously: a loaded CI runner delivers late) until an event names `name`.
        fn wait_for(&self, name: &str, what: &str) {
            let started = Instant::now();
            while !self.has(name) {
                assert!(started.elapsed() < Duration::from_secs(30), "no event for {what} ({name})");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// Waits until no event has come for `quiet`.
        fn settle(&self, quiet: Duration) {
            let mut last = (self.count(), Instant::now());
            let started = Instant::now();
            while last.1.elapsed() < quiet {
                assert!(started.elapsed() < Duration::from_secs(60), "the events never stopped");
                std::thread::sleep(Duration::from_millis(50));
                let now = self.count();
                if now != last.0 {
                    last = (now, Instant::now());
                }
            }
        }
    }

    #[test]
    fn the_real_watcher_reports_writes_below_the_folder_but_not_reads() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().to_path_buf();
        // Made before the watch starts and never written after: any event for it comes of reading.
        std::fs::write(root.join("reads.txt"), "read me").unwrap();
        let (seen, callback) = Seen::new();
        let handle = watch(&root, callback).unwrap();

        std::fs::write(root.join("a.txt"), "one").unwrap();
        seen.wait_for("a.txt", "a created file");

        // A folder made after the watch started is watched too, and so are the files made in it.
        std::fs::create_dir(root.join("sub")).unwrap();
        seen.wait_for("sub", "a created folder");
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(root.join("sub").join("b.txt"), "two").unwrap();
        seen.wait_for("b.txt", "a file in a new folder");

        std::fs::rename(root.join("a.txt"), root.join("c.txt")).unwrap();
        seen.wait_for("c.txt", "a renamed file");
        std::fs::remove_file(root.join("c.txt")).unwrap();
        seen.settle(Duration::from_secs(2));

        // Reading changes nothing: reading the file adds no event that names it. Count first: FSEvents (macOS) can
        // still report its creation, made just before the watch started, and late events of the writes above can
        // arrive on a loaded machine.
        let named = |name: &str| seen.0.lock().unwrap().iter().flatten().filter(|path| path.ends_with(name)).count();
        let before = named("reads.txt");
        assert_eq!(std::fs::read_to_string(root.join("reads.txt")).unwrap(), "read me");
        assert!(std::fs::read_dir(&root).unwrap().count() >= 1);
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(named("reads.txt"), before, "{:?}", seen.0.lock().unwrap());

        // Every path starts with the folder as the caller spelled it.
        assert!(seen.0.lock().unwrap().iter().flatten().all(|path| path.starts_with(&root)));

        // Dropping the handle ends the watch.
        drop(handle);
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(root.join("late.txt"), "x").unwrap();
        std::thread::sleep(Duration::from_secs(1));
        assert!(!seen.has("late.txt"));
    }

    #[test]
    fn a_folder_that_does_not_exist_cannot_be_watched() {
        let folder = tempfile::tempdir().unwrap();
        let (_seen, callback) = Seen::new();
        let error = watch(&folder.path().join("missing"), callback).err().expect("an error");
        assert!(error.to_string().starts_with("cannot watch "), "{error}");
    }
}
