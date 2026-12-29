//! Port of `Workflow/DraftStore.cs`.
//!
//! Commit message drafts per checkout (keyed by the checkout's Git directory), kept across view switches, repository
//! switches and restarts until committed. Stored beside the settings file as `<settings>.drafts.json`, written
//! atomically off the UI thread after a short pause in typing and by `flush`.
//!
//! Deviations from C#: there is no `AppDomain.ProcessExit` hook in Rust, so the composer's view model calls `flush()`
//! from the app's quit handler (GPUI waits for it up to `SHUTDOWN_TIMEOUT`, which every close of the last window
//! reaches); `load` and `when_written` block (C#: `LoadAsync` and
//! `WhenWrittenAsync` return tasks; callers run `load` on a worker); the time source is a `Clock`.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use crate::settings::PathKeys;
use crate::settings::json::{OrderedMap, date};
use crate::threading::{Clock, SystemClock, TimerHandle};

/// A draft and when it was last typed (C#: `DraftStore.Draft`). The file holds `Text` and `Updated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Draft {
    #[serde(default, deserialize_with = "crate::settings::json::nullable_string")]
    pub text: String,
    #[serde(with = "date")]
    pub updated: DateTime<FixedOffset>,
}

/// C#: `DraftStore`.
pub struct DraftStore {
    file: Option<PathBuf>,
    clock: Arc<dyn Clock>,
    inner: Arc<Inner>,
}

struct Inner {
    file: Option<PathBuf>,
    state: Mutex<State>,
    /// Serialises writes (C# chains them with `ContinueWith`).
    write_lock: Mutex<()>,
    writers: Mutex<Vec<JoinHandle<()>>>,
    /// The drafts file could not be read, so what is in memory is not what the file holds: writing it now would replace
    /// the saved messages of every other checkout with this session's. Nothing is written until a load succeeds.
    saving_blocked: AtomicBool,
    /// Where the unsaved drafts went when the drafts file stayed unreadable until the close.
    beside: Mutex<Option<PathBuf>>,
    /// Copies an earlier session left (see `DraftStore::take_recovered_copies`).
    recovered: Mutex<Vec<PathBuf>>,
}

#[derive(Default)]
struct State {
    /// Drafts cleared (committed, removed) while saving was blocked: the file may still hold them, and the merge of a
    /// later load must not bring them back.
    cleared: std::collections::HashSet<String>,
    /// Repositories forgotten while saving was blocked (their common directories): the merge skips their checkouts.
    forgotten: Vec<String>,
    /// Folded key -> entry.
    drafts: HashMap<String, Entry>,
    next_sequence: u64,
    timer: Option<TimerHandle>,
    pending: Option<String>,
}

struct Entry {
    /// The key as first written (the file keeps this spelling).
    key: String,
    draft: Draft,
    /// Insertion order, which settles ties when the oldest drafts go.
    sequence: u64,
}

impl DraftStore {
    pub const MAXIMUM_ENTRIES: usize = 200;
    const SAVE_DELAY: Duration = Duration::from_millis(400);

    /// A store backed by `file`, or an in-memory one for `None` (tests, previews).
    pub fn new(file: Option<PathBuf>) -> Self {
        Self::with_clock(file, Arc::new(SystemClock))
    }

    pub fn with_clock(file: Option<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        let inner = Arc::new(Inner {
            file: file.clone(),
            state: Mutex::new(State::default()),
            write_lock: Mutex::new(()),
            writers: Mutex::new(Vec::new()),
            saving_blocked: AtomicBool::new(false),
            beside: Mutex::new(None),
            recovered: Mutex::new(Vec::new()),
        });
        DraftStore { file, clock, inner }
    }

    /// The drafts file, or `None` for an in-memory store.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// The drafts file next to a settings file: `settings.json` -> `settings.drafts.json`.
    pub fn path_beside(settings_file: &Path) -> PathBuf {
        let full = std::path::absolute(settings_file).unwrap_or_else(|_| settings_file.to_path_buf());
        let directory = full.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        let stem = settings_file.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
        directory.join(format!("{stem}.drafts.json"))
    }

    /// Reads the file. A file that is not there is no drafts; a damaged one is ignored (drafts are a convenience, not
    /// settings). A file that is there and cannot be read is an error: nothing is written until a later load succeeds
    /// (the drafts typed meanwhile stay in memory and are merged in then). Blocking: call it on a worker.
    pub fn load(&self) -> Result<(), String> {
        self.inner.load()
    }

    /// The saved drafts are not known (the file could not be read, or the read failed): nothing is written until a
    /// load succeeds, so that the messages of other checkouts in the file are not lost.
    pub fn block_saving(&self) {
        self.inner.block_saving();
    }

    /// Whether writes are held back (see `block_saving`).
    pub fn is_saving_blocked(&self) -> bool {
        self.inner.saving_blocked.load(Ordering::SeqCst)
    }

    /// The draft of a checkout, or the empty string.
    pub fn get(&self, key: &str) -> String {
        let folded = PathKeys::fold(&PathKeys::normalize(key));
        let state = self.inner.state();
        state.drafts.get(&folded).map(|entry| entry.draft.text.clone()).unwrap_or_default()
    }

    /// Sets the draft; the empty string removes it. Schedules a save after a pause.
    pub fn set(&self, key: &str, text: &str) {
        let key = PathKeys::normalize(key);
        let folded = PathKeys::fold(&key);
        {
            let mut state = self.inner.state();
            if text.is_empty() {
                let blocked = self.is_saving_blocked();
                if blocked {
                    state.cleared.insert(folded.clone());
                }
                if state.drafts.remove(&folded).is_none() && !blocked {
                    return;
                }
            } else {
                state.cleared.remove(&folded);
                let updated = self.clock.now().fixed_offset();
                match state.drafts.get_mut(&folded) {
                    Some(existing) if existing.draft.text == text => return,
                    Some(existing) => existing.draft = Draft { text: text.to_string(), updated },
                    None => {
                        let sequence = state.next_sequence;
                        state.next_sequence += 1;
                        state
                            .drafts
                            .insert(folded, Entry { key, draft: Draft { text: text.to_string(), updated }, sequence });
                    }
                }
                trim(&mut state);
            }
        }
        self.schedule_save();
    }

    pub fn remove(&self, key: &str) {
        self.set(key, "");
    }

    /// Removes the draft while it is `text`: what was typed meanwhile stays.
    pub fn remove_if_is(&self, key: &str, text: &str) {
        let folded = PathKeys::fold(&PathKeys::normalize(key));
        let removed = {
            let mut state = self.inner.state();
            let is_same = state.drafts.get(&folded).is_some_and(|entry| entry.draft.text == text);
            if is_same && self.is_saving_blocked() {
                state.cleared.insert(folded.clone());
            }
            is_same && state.drafts.remove(&folded).is_some()
        };
        if removed {
            self.schedule_save();
        }
    }

    /// Removes the drafts of every checkout of a repository: its main checkout (Git directory = common directory) and
    /// its linked worktrees (`<common>/worktrees/<name>`). Returns how many were removed.
    pub fn remove_repository(&self, common_directory: &str) -> usize {
        let common = PathKeys::normalize(common_directory);
        let sep = std::path::MAIN_SEPARATOR;
        let linked = format!("{common}{sep}worktrees{sep}");
        let removed = {
            let mut state = self.inner.state();
            if self.is_saving_blocked() {
                state.forgotten.push(common.clone());
            }
            let before = state.drafts.len();
            state.drafts.retain(|_, entry| {
                !(PathKeys::same(Some(&entry.key), Some(&common)) || PathKeys::starts_with(&entry.key, &linked))
            });
            before - state.drafts.len()
        };
        if removed > 0 {
            self.schedule_save();
        }
        removed
    }

    /// Writes pending changes now (synchronously). Safe from any thread.
    pub fn flush(&self) {
        // Saving is held back because the file could not be read: try once more now (the lock may be gone), merge, and
        // write when that works. What was typed meanwhile is never dropped on the way out.
        // (a panic in the read counts as "could not be read": the copy is made all the same)
        let unread = || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.load()))
                .unwrap_or_else(|_| Err("the read failed unexpectedly".to_string()))
                .is_err()
        };
        if self.is_saving_blocked() && unread() {
            // The file still cannot be read, and this is the last chance: what was typed goes to a new file beside it,
            // never over the unreadable one, so that nothing is lost without a trace.
            self.inner.save_beside();
            return;
        }
        {
            let mut state = self.inner.state();
            state.timer = None;
            state.pending = Some(snapshot(&state));
        }
        // The file can be read but not written (another program holds it): the text is not lost, it goes beside it.
        if !self.inner.write() {
            self.inner.save_beside();
        }
    }

    /// The copies of unsaved drafts that an earlier session left beside the drafts file, found by the last `load`.
    /// They are renamed to `<name>.kept` here, so each is told once; a `load` that nobody asks about (the read at the
    /// close) leaves them where they are, and the next start finds them.
    pub fn take_recovered_copies(&self) -> Vec<PathBuf> {
        let found =
            std::mem::take(&mut *self.inner.recovered.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        let mut kept = Vec::new();
        for path in found {
            let target = PathBuf::from(format!("{}.kept", path.display()));
            if !target.exists() && fs::rename(&path, &target).is_ok() {
                kept.push(target);
            }
        }
        kept
    }

    /// The file the unsaved drafts were written to at the last `flush` that could not read the drafts file, if any.
    pub fn unsaved_copy(&self) -> Option<PathBuf> {
        self.inner.beside.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Returns when the scheduled writes (if any) have finished. For tests.
    pub fn when_written(&self) {
        let handles: Vec<JoinHandle<()>> = std::mem::take(&mut *self.inner.writers.lock().unwrap());
        for handle in handles {
            let _ = handle.join();
        }
    }

    fn schedule_save(&self) {
        if self.file.is_none() {
            return;
        }
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        let mut state = self.inner.state();
        state.timer = Some(self.clock.timer(
            Self::SAVE_DELAY,
            Box::new(move || {
                let Some(inner) = weak.upgrade() else { return };
                let writer = inner.clone();
                // a blocked store reads the file again first (on the writer's thread) and writes only when that works
                if let Ok(handle) = thread::Builder::new().name("sgd-drafts-writer".into()).spawn(move || {
                    if writer.saving_blocked.load(Ordering::SeqCst) && writer.load().is_err() {
                        return;
                    }
                    {
                        let mut state = writer.state();
                        state.pending = Some(snapshot(&state));
                    }
                    let _ = writer.write();
                }) {
                    inner.writers.lock().unwrap().push(handle);
                }
            }),
        ));
    }
}

/// The file's text: an object of drafts by key, indented (C#: `WriteIndented`).
fn snapshot(state: &State) -> String {
    struct Drafts<'a>(Vec<&'a Entry>);

    impl Serialize for Drafts<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(self.0.len()))?;
            for entry in &self.0 {
                map.serialize_entry(&entry.key, &entry.draft)?;
            }
            map.end()
        }
    }

    let mut entries: Vec<&Entry> = state.drafts.values().collect();
    entries.sort_by_key(|entry| entry.sequence);
    serde_json::to_string_pretty(&Drafts(entries)).expect("drafts serialize to JSON")
}

/// Drops the oldest drafts beyond `MAXIMUM_ENTRIES`.
fn trim(state: &mut State) {
    if state.drafts.len() <= DraftStore::MAXIMUM_ENTRIES {
        return;
    }
    let mut order: Vec<(DateTime<FixedOffset>, u64, String)> =
        state.drafts.iter().map(|(folded, entry)| (entry.draft.updated, entry.sequence, folded.clone())).collect();
    order.sort();
    let excess = state.drafts.len() - DraftStore::MAXIMUM_ENTRIES;
    for (_, _, folded) in order.into_iter().take(excess) {
        state.drafts.remove(&folded);
    }
}

/// For tests that need the read of one drafts file to panic (a fake of a library that fails): keyed by the file, so that
/// tests running side by side do not meet each other's.
#[cfg(any(test, feature = "test-support"))]
pub mod test_hooks {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static PANIC_FOR: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// The next reads of `file` panic until `panic_reading(file, false)`.
    pub fn panic_reading(file: &Path, on: bool) {
        let mut list = PANIC_FOR.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        list.retain(|path| path != file);
        if on {
            list.push(file.to_path_buf());
        }
    }

    pub(super) fn panics_for(file: &Path) -> bool {
        PANIC_FOR.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().any(|path| path == file)
    }
}

static TEMPORARY_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Inner {
    fn load(&self) -> Result<(), String> {
        let Some(file) = &self.file else { return Ok(()) };
        #[cfg(any(test, feature = "test-support"))]
        if test_hooks::panics_for(file) {
            panic!("a test makes the read of the drafts file fail");
        }
        let bytes = match fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.saving_blocked.store(false, Ordering::SeqCst);
                self.find_copies(file);
                return Ok(());
            }
            Err(error) => {
                self.block_saving();
                return Err(format!("{} could not be read: {error}", file.display()));
            }
        };
        self.saving_blocked.store(false, Ordering::SeqCst);
        self.find_copies(file);
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let parsed = match serde_json::from_str::<OrderedMap<Option<Draft>>>(text) {
            Ok(parsed) => parsed,
            Err(_) if text.trim().is_empty() => return Ok(()),
            Err(error) => {
                // A file that is there but is not what a drafts file is: it is put aside, whole, before the first write
                // replaces it (it may hold messages that a person can still read).
                return match set_aside(file) {
                    Ok(kept) => {
                        log::warn!(
                            "the saved commit messages are not valid JSON ({error}); the file was kept as {}",
                            kept.display()
                        );
                        Ok(())
                    }
                    Err(failed) => {
                        self.block_saving();
                        Err(format!(
                            "{} is not valid JSON ({error}) and could not be put aside ({failed})",
                            file.display()
                        ))
                    }
                };
            }
        };
        let mut state = self.state();
        let sep = std::path::MAIN_SEPARATOR;
        let forgotten: Vec<(String, String)> =
            state.forgotten.iter().map(|common| (common.clone(), format!("{common}{sep}worktrees{sep}"))).collect();
        for (key, draft) in parsed.0 {
            let Some(draft) = draft.filter(|draft| !draft.text.is_empty()) else { continue };
            let key = PathKeys::normalize(&key);
            let folded = PathKeys::fold(&key);
            // cleared or forgotten while the file could not be read: the file's copy is the old one
            if state.cleared.contains(&folded)
                || forgotten.iter().any(|(common, linked)| {
                    PathKeys::same(Some(&key), Some(common)) || PathKeys::starts_with(&key, linked)
                })
            {
                continue;
            }
            if !state.drafts.contains_key(&folded) {
                let sequence = state.next_sequence;
                state.next_sequence += 1;
                state.drafts.insert(folded, Entry { key, draft, sequence });
            }
        }
        state.cleared.clear();
        state.forgotten.clear();
        Ok(())
    }

    fn block_saving(&self) {
        self.saving_blocked.store(true, Ordering::SeqCst);
    }

    /// Copies of unsaved drafts that an earlier session left beside the file: kept, and told once.
    fn find_copies(&self, file: &Path) {
        // this session's own copy (made at a close) is not "recovered"
        let own = self.beside.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut found = copies_beside(file);
        found.retain(|path| Some(path) != own.as_ref());
        *self.recovered.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = found;
    }

    /// Writes what is in memory to `<name>.unsaved-<seconds>.json` beside the drafts file (never over it).
    fn save_beside(&self) {
        let Some(file) = &self.file else { return };
        let _serial = self.write_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = {
            let mut state = self.state();
            state.pending = None;
            if state.drafts.is_empty() {
                return;
            }
            snapshot(&state)
        };
        let stem = file.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
        let seconds =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        match write_new_copy(file, &stem, seconds, &snapshot) {
            Ok(target) => {
                log::warn!(
                    "the saved commit messages could not be read; the messages typed in this session were written to {}",
                    target.display()
                );
                *self.beside.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(target);
            }
            Err(error) => log::error!(
                "the saved commit messages could not be saved, and the messages typed in this session could not be \
                 written beside {} either: {error}",
                file.display()
            ),
        }
    }

    /// The state, also after a panic in a thread that held it (a draft is a convenience; the next keystroke must not
    /// panic because of an earlier one).
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Writes the pending snapshot. `false` when the write failed (the caller at the close makes a copy then); a
    /// scheduled write ignores that, as in C#: drafts are a convenience.
    fn write(&self) -> bool {
        let _serial = self.write_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = self.state().pending.take();
        if self.saving_blocked.load(Ordering::SeqCst) {
            return true;
        }
        let (Some(snapshot), Some(file)) = (snapshot, &self.file) else { return true };
        write_once(file, &snapshot).is_ok()
    }
}

/// Writes `snapshot` to a new file `<stem>.unsaved-<seconds>.json` beside `file` (`-2`, `-3`, … when that name is
/// taken): an earlier copy is never replaced.
fn write_new_copy(file: &Path, stem: &str, seconds: u64, snapshot: &str) -> std::io::Result<PathBuf> {
    for n in 1..1000 {
        let name = if n == 1 {
            format!("{stem}.unsaved-{seconds}.json")
        } else {
            format!("{stem}.unsaved-{seconds}-{n}.json")
        };
        let target = file.with_file_name(name);
        match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut stream) => {
                let written = stream.write_all(snapshot.as_bytes()).and_then(|()| stream.sync_all());
                if let Err(error) = written {
                    drop(stream);
                    let _ = fs::remove_file(&target);
                    return Err(error);
                }
                return Ok(target);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::other("every name for a copy is taken"))
}

/// The copies an earlier session left beside `file` (`<stem>.unsaved-<seconds>[-n].json`), oldest name first.
fn copies_beside(file: &Path) -> Vec<PathBuf> {
    let Some(directory) = file.parent() else { return Vec::new() };
    let stem = file.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    let prefix = format!("{stem}.unsaved-");
    let Ok(entries) = fs::read_dir(directory) else { return Vec::new() };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".json"))
        })
        .collect();
    found.sort();
    found
}

/// Renames `file` to `<name>.bad` (`.bad-2`, … when that is taken), and returns the new name.
fn set_aside(file: &Path) -> std::io::Result<PathBuf> {
    let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    for n in 1..1000 {
        let suffix = if n == 1 { "bad".to_string() } else { format!("bad-{n}") };
        let target = file.with_file_name(format!("{name}.{suffix}"));
        if target.exists() {
            continue;
        }
        fs::rename(file, &target)?;
        return Ok(target);
    }
    Err(std::io::Error::other("every name for a copy is taken"))
}

fn write_once(file: &Path, snapshot: &str) -> std::io::Result<()> {
    let directory = std::path::absolute(file)?.parent().map(Path::to_path_buf).unwrap_or_default();
    fs::create_dir_all(&directory)?;
    let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let unique = format!(
        "{:x}{:x}{:x}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0),
        TEMPORARY_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let temporary = directory.join(format!("{name}.{unique}.tmp"));
    let result = (|| {
        let mut stream = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        stream.write_all(snapshot.as_bytes())?;
        drop(stream);
        fs::rename(&temporary, file)
    })();
    let _ = fs::remove_file(&temporary);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threading::ManualClock;

    fn rooted(windows_path: &str) -> String {
        if cfg!(windows) { windows_path.to_string() } else { windows_path[2..].replace('\\', "/") }
    }

    // C#: DraftStoreTests.Drafts_survive_a_restart_and_an_empty_draft_is_removed.
    #[test]
    fn drafts_survive_a_restart_and_an_empty_draft_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let file = DraftStore::path_beside(&root.path().join("desktop-settings.json"));
        assert!(file.to_string_lossy().ends_with("desktop-settings.drafts.json"));
        let git = rooted(r"C:\dev\orchard\.git");
        let linked = rooted(r"C:\dev\orchard\.git\worktrees\feature");
        let store = DraftStore::new(Some(file.clone()));
        store.set(&git, "Summary\n\nBody with ünïcödé");
        store.set(&linked, "Other draft");
        store.flush();
        let reloaded = DraftStore::new(Some(file.clone()));
        reloaded.load().unwrap();
        assert_eq!(reloaded.get(&format!("{git}{}", std::path::MAIN_SEPARATOR)), "Summary\n\nBody with ünïcödé");
        assert_eq!(reloaded.get(&linked), "Other draft");
        reloaded.remove(&git);
        reloaded.flush();
        let third = DraftStore::new(Some(file));
        third.load().unwrap();
        assert_eq!(third.get(&git), "");
        assert_eq!(third.get(&linked), "Other draft");
    }

    // C#: DraftStoreTests.Typing_is_saved_after_a_pause_not_per_keystroke.
    #[test]
    fn typing_is_saved_after_a_pause_not_per_keystroke() {
        let clock = ManualClock::new();
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let store = DraftStore::with_clock(Some(file.clone()), clock.clone());
        store.set("key", "a");
        store.set("key", "ab");
        assert!(!file.exists());
        clock.advance(Duration::from_millis(399));
        store.when_written();
        assert!(!file.exists());
        clock.advance(Duration::from_millis(101));
        store.when_written();
        assert!(fs::read_to_string(&file).unwrap().contains("\"ab\""));
    }

    // C#: DraftStoreTests.A_damaged_file_is_ignored.
    #[test]
    fn a_damaged_file_is_ignored() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        fs::write(&file, "{ not json").unwrap();
        let store = DraftStore::new(Some(file));
        store.load().unwrap();
        assert_eq!(store.get("anything"), "");
    }

    #[test]
    fn the_file_is_the_dotnet_shape_and_reads_back_with_empty_and_null_drafts_dropped() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        fs::write(
            &file,
            "\u{feff}{\"/a\": {\"Text\": \"kept\", \"Updated\": \"2026-12-05T12:00:00+00:00\"},\n \"/b\": {\"Text\": \"\", \"Updated\": \"2026-12-05T12:00:00+00:00\"},\n \"/c\": null}",
        )
        .unwrap();
        let clock = ManualClock::new();
        let store = DraftStore::with_clock(Some(file.clone()), clock);
        store.load().unwrap();
        assert_eq!(store.get("/a"), "kept");
        assert_eq!(store.get("/b"), "");
        store.flush();
        let written = fs::read_to_string(&file).unwrap();
        assert!(written.contains("\"Text\": \"kept\""), "{written}");
        assert!(written.contains("\"Updated\": \"2026-12-05T12:00:00+00:00\""), "{written}");
        assert!(!written.contains("/b"));
    }

    #[test]
    fn an_in_memory_store_keeps_drafts_and_never_writes() {
        let store = DraftStore::new(None);
        store.set("k", "text");
        assert_eq!(store.get("k"), "text");
        store.set("k", "text"); // unchanged
        store.flush();
        store.remove("k");
        assert_eq!(store.get("k"), "");
        assert!(store.file().is_none());
    }

    #[test]
    fn removing_a_repository_removes_its_checkouts_and_the_oldest_drafts_go_beyond_the_limit() {
        let store = DraftStore::new(None);
        let sep = std::path::MAIN_SEPARATOR;
        let common = format!("{sep}srv{sep}orchard{sep}.git");
        store.set(&common, "main");
        store.set(&format!("{common}{sep}worktrees{sep}feature"), "linked");
        store.set(&format!("{sep}srv{sep}other{sep}.git"), "other");
        store.set(&format!("{common}x"), "not a checkout of it");
        assert_eq!(store.remove_repository(&common), 2);
        assert_eq!(store.get(&common), "");
        assert_eq!(store.get(&format!("{sep}srv{sep}other{sep}.git")), "other");
        assert_eq!(store.remove_repository(&common), 0);

        let clock = ManualClock::new();
        let capped = DraftStore::with_clock(None, clock.clone());
        for index in 0..DraftStore::MAXIMUM_ENTRIES + 5 {
            capped.set(&format!("{sep}k{index}"), "text");
            clock.advance(Duration::from_secs(1));
        }
        assert_eq!(capped.get(&format!("{sep}k0")), "");
        assert_eq!(capped.get(&format!("{sep}k4")), "");
        assert_eq!(capped.get(&format!("{sep}k5")), "text");
        assert_eq!(capped.get(&format!("{sep}k{}", DraftStore::MAXIMUM_ENTRIES + 4)), "text");
    }

    /// M1 of the review of the guards: a drafts file that is there and cannot be read (locked, or the read failed) was
    /// taken for "no drafts", and the first edit wrote a file with only this session's message: the other checkouts'
    /// unsent messages were gone. Nothing is written until a load succeeds, and what was typed meanwhile is merged in.
    #[test]
    fn a_drafts_file_that_could_not_be_read_is_not_overwritten_and_a_later_load_merges() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let (first, second) = (rooted(r"C:\dev\one\.git"), rooted(r"C:\dev\two\.git"));
        // a folder where the file is: reading it fails, whatever the platform
        fs::create_dir(&file).unwrap();
        let store = DraftStore::new(Some(file.clone()));
        assert!(store.load().is_err());
        assert!(store.is_saving_blocked());
        store.set(&second, "typed after the failed read");
        // the file becomes readable (the lock is gone) with the messages of other checkouts in it
        // still unreadable: nothing is written, and a flush (the close) cannot write either
        store.flush();
        assert!(file.is_dir(), "the file was written while the saved drafts were unknown");
        fs::remove_dir(&file).unwrap();
        let saved = r#"{ "ONE": { "Text": "unsent message", "Updated": "2026-12-16T10:00:00+00:00" } }"#
            .replace("ONE", &first.replace('\\', "\\\\"));
        fs::write(&file, &saved).unwrap();
        // the file is readable again: the next load (here the flush's own) merges it in and lets the store write
        store.set(&second, "typed again");
        store.flush();
        assert!(!store.is_saving_blocked());
        assert_eq!(store.get(&first), "unsent message");
        assert_eq!(store.get(&second), "typed again");
        let again = DraftStore::new(Some(file));
        again.load().unwrap();
        assert_eq!(again.get(&first), "unsent message");
        assert_eq!(again.get(&second), "typed again");
    }

    /// A panic while the drafts are read blocks saving as a failed read does.
    #[test]
    fn saving_can_be_blocked_by_the_caller_and_a_draft_store_survives_a_poisoned_state() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let store = Arc::new(DraftStore::new(Some(file.clone())));
        // unreadable: the file is a folder
        fs::create_dir(&file).unwrap();
        assert!(store.load().is_err());
        store.set("a", "text");
        store.flush();
        assert!(file.is_dir());
        let poisoner = store.clone();
        let _ = thread::spawn(move || {
            let _held = poisoner.inner.state.lock().unwrap();
            panic!("a thread that held the drafts dies");
        })
        .join();
        // no panic on the next keystroke
        store.set("b", "more");
        assert_eq!(store.get("b"), "more");
    }

    fn entry_of(key: &str, text: &str) -> String {
        r#""ONE": { "Text": "TEXT", "Updated": "2026-12-16T10:00:00+00:00" }"#
            .replace("ONE", &key.replace('\\', "\\\\"))
            .replace("TEXT", text)
    }

    fn saved_with(first: &str, text: &str) -> String {
        format!("{{ {} }}", entry_of(first, text))
    }

    /// N1 of the recheck: text typed while saving was blocked was lost when the window closed (`flush` returned at
    /// once) and the timer did nothing. Both read the file again first and write when that works.
    #[test]
    fn what_is_typed_while_saving_is_blocked_is_written_when_the_file_can_be_read_again() {
        let clock = ManualClock::new();
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let (first, second) = (rooted(r"C:\dev\one\.git"), rooted(r"C:\dev\two\.git"));
        fs::create_dir(&file).unwrap();
        let store = DraftStore::with_clock(Some(file.clone()), clock.clone());
        assert!(store.load().is_err());
        store.set(&second, "typed while the file was held");
        // the timer fires while the file is still held: nothing is written, nothing is lost
        clock.advance(Duration::from_millis(500));
        store.when_written();
        assert!(file.is_dir());
        assert!(store.is_saving_blocked());
        assert_eq!(store.get(&second), "typed while the file was held");
        // released: the next timer reads the file, merges it and writes both
        fs::remove_dir(&file).unwrap();
        fs::write(&file, saved_with(&first, "unsent message")).unwrap();
        store.set(&second, "typed while the file was held, more");
        clock.advance(Duration::from_millis(500));
        store.when_written();
        assert!(!store.is_saving_blocked());
        let again = DraftStore::new(Some(file.clone()));
        again.load().unwrap();
        assert_eq!(again.get(&first), "unsent message");
        assert_eq!(again.get(&second), "typed while the file was held, more");
        // and a close (flush) does the same
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let closing = DraftStore::new(Some(file.clone()));
        assert!(closing.load().is_err());
        closing.set(&second, "typed just before the close");
        fs::remove_dir(&file).unwrap();
        fs::write(&file, saved_with(&first, "unsent message")).unwrap();
        closing.flush();
        let last = DraftStore::new(Some(file));
        last.load().unwrap();
        assert_eq!(last.get(&first), "unsent message");
        assert_eq!(last.get(&second), "typed just before the close");
    }

    /// N2 of the recheck: a draft cleared (a commit, a forgotten repository) while saving was blocked came back with the
    /// merge, because the file still held it.
    #[test]
    fn a_draft_cleared_while_saving_was_blocked_does_not_come_back_with_the_merge() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let (first, second) = (rooted(r"C:\dev\one\.git"), rooted(r"C:\dev\two\.git"));
        fs::create_dir(&file).unwrap();
        let store = DraftStore::new(Some(file.clone()));
        assert!(store.load().is_err());
        // the committed message of `first` (never in memory: the read failed) and a forgotten repository `second`
        store.remove(&first);
        assert_eq!(store.remove_repository(&second), 0);
        fs::remove_dir(&file).unwrap();
        let both = format!(
            "{{ {}, {}, {} }}",
            entry_of(&first, "Old unsent message"),
            entry_of(&second, "Forgotten"),
            entry_of(&rooted(r"C:\dev\three\.git"), "Kept")
        );
        fs::write(&file, both).unwrap();
        store.flush();
        assert!(!store.is_saving_blocked());
        assert_eq!(store.get(&first), "");
        assert_eq!(store.get(&second), "");
        assert_eq!(store.get(&rooted(r"C:\dev\three\.git")), "Kept");
        let written = fs::read_to_string(&file).unwrap();
        assert!(!written.contains("Old unsent message") && !written.contains("Forgotten"), "{written}");
        assert!(written.contains("Kept"));
        // typing again after a clear keeps the new text
        let again = DraftStore::new(Some(root.path().join("other.json")));
        again.set(&first, "x");
        assert_eq!(again.get(&first), "x");
    }

    /// The drafts file stays unreadable until the close: what was typed goes to a new file beside it, which holds it.
    #[test]
    fn what_is_typed_while_the_file_stays_unreadable_is_written_beside_it_at_the_close() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let key = rooted(r"C:\dev\two\.git");
        fs::create_dir(&file).unwrap();
        let store = DraftStore::new(Some(file.clone()));
        assert!(store.load().is_err());
        store.set(&key, "typed while the file was held");
        store.flush();
        assert!(file.is_dir(), "the unreadable file was touched");
        let beside = store.unsaved_copy().expect("a file beside");
        assert_eq!(beside.parent(), file.parent());
        assert!(beside.file_name().unwrap().to_string_lossy().starts_with("drafts.unsaved-"), "{beside:?}");
        let saved = DraftStore::new(Some(beside));
        saved.load().unwrap();
        assert_eq!(saved.get(&key), "typed while the file was held");
        // nothing typed, nothing written
        let quiet = DraftStore::new(Some(root.path().join("quiet.json")));
        fs::create_dir(root.path().join("quiet.json")).unwrap();
        assert!(quiet.load().is_err());
        quiet.flush();
        assert!(quiet.unsaved_copy().is_none());
    }

    /// A file that can be read but is not JSON is moved aside, whole, before the first write replaces it.
    #[test]
    fn a_drafts_file_that_is_not_json_is_kept_aside_before_it_is_replaced() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let key = rooted(r"C:\dev\two\.git");
        fs::write(&file, "{ this is not json, but a person's text: Important message").unwrap();
        let store = DraftStore::new(Some(file.clone()));
        store.load().unwrap();
        store.set(&key, "new draft");
        store.flush();
        let kept = fs::read_to_string(root.path().join("drafts.json.bad")).unwrap();
        assert!(kept.contains("Important message"), "{kept}");
        let again = DraftStore::new(Some(file.clone()));
        again.load().unwrap();
        assert_eq!(again.get(&key), "new draft");
        // a second bad file does not replace the first copy
        fs::write(&file, "also not json").unwrap();
        let third = DraftStore::new(Some(file.clone()));
        third.load().unwrap();
        assert!(root.path().join("drafts.json.bad-2").exists());
        assert!(fs::read_to_string(root.path().join("drafts.json.bad")).unwrap().contains("Important message"));
        // an empty file is no drafts, not a damaged file
        fs::write(&file, "  \n").unwrap();
        DraftStore::new(Some(file.clone())).load().unwrap();
        assert!(file.exists());
    }

    /// N4: two closes in one second do not replace each other's copy.
    #[test]
    fn a_copy_beside_the_file_never_replaces_an_earlier_copy() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let key = rooted(r"C:\dev\two\.git");
        fs::create_dir(&file).unwrap();
        let mut copies = Vec::new();
        for text in ["first close", "second close", "third close"] {
            let store = DraftStore::new(Some(file.clone()));
            assert!(store.load().is_err());
            store.set(&key, text);
            store.flush();
            copies.push((store.unsaved_copy().expect("a copy"), text));
        }
        for (copy, text) in &copies {
            let saved = DraftStore::new(Some(copy.clone()));
            saved.load().unwrap();
            assert_eq!(saved.get(&key), *text, "{copy:?}");
        }
        let names: std::collections::HashSet<_> = copies.iter().map(|(copy, _)| copy.clone()).collect();
        assert_eq!(names.len(), 3);
    }

    /// N5: a drafts file that reads fine but is held by another program at the close: the text goes beside it.
    #[cfg(windows)]
    #[test]
    fn a_file_that_can_be_read_but_not_written_at_the_close_gets_a_copy_beside_it() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let key = rooted(r"C:\dev\two\.git");
        fs::write(&file, "{}").unwrap();
        let store = DraftStore::new(Some(file.clone()));
        store.load().unwrap();
        store.set(&key, "typed just before the close");
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        store.flush();
        drop(held);
        let copy = store.unsaved_copy().expect("a copy beside the held file");
        let saved = DraftStore::new(Some(copy));
        saved.load().unwrap();
        assert_eq!(saved.get(&key), "typed just before the close");
    }

    /// I5: the next session finds the copy, keeps it as `.kept` and reports it once.
    #[test]
    fn the_next_session_finds_a_copy_once_and_keeps_it() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let key = rooted(r"C:\dev\two\.git");
        fs::create_dir(&file).unwrap();
        let closing = DraftStore::new(Some(file.clone()));
        assert!(closing.load().is_err());
        closing.set(&key, "typed while the file was held");
        closing.flush();
        let copy = closing.unsaved_copy().unwrap();
        fs::remove_dir(&file).unwrap();
        let next = DraftStore::new(Some(file.clone()));
        next.load().unwrap();
        let found = next.take_recovered_copies();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].to_string_lossy().ends_with(".json.kept"), "{found:?}");
        assert!(!copy.exists());
        assert!(fs::read_to_string(&found[0]).unwrap().contains("typed while the file was held"));
        assert!(next.take_recovered_copies().is_empty(), "told once");
        let later = DraftStore::new(Some(file));
        later.load().unwrap();
        assert!(later.take_recovered_copies().is_empty(), "the kept copy is not told again");
    }

    /// F2: a read that nobody asked about (the one at the close) does not use up the copy: the next start tells it.
    #[test]
    fn a_read_at_the_close_leaves_the_copy_for_the_next_start() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("drafts.json");
        let key = rooted(r"C:\dev\two\.git");
        fs::create_dir(&file).unwrap();
        let earlier = DraftStore::new(Some(file.clone()));
        assert!(earlier.load().is_err());
        earlier.set(&key, "typed while the file was held");
        earlier.flush();
        let copy = earlier.unsaved_copy().unwrap();
        fs::remove_dir(&file).unwrap();
        let closing = DraftStore::new(Some(file.clone()));
        closing.load().unwrap();
        closing.flush();
        assert!(copy.exists(), "the read at the close must not rename the copy");
        let next = DraftStore::new(Some(file));
        next.load().unwrap();
        assert_eq!(next.take_recovered_copies().len(), 1);
    }
}
