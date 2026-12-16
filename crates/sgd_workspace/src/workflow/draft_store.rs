//! Port of `Workflow/DraftStore.cs`.
//!
//! Commit message drafts per checkout (keyed by the checkout's Git directory), kept across view switches, repository
//! switches and restarts until committed. Stored beside the settings file as `<settings>.drafts.json`, written
//! atomically off the UI thread after a short pause in typing and by `flush`.
//!
//! Deviations from C#: there is no `AppDomain.ProcessExit` hook in Rust, so the app calls `flush()` when it quits
//! (the lead wires that into the window's close); `load` and `when_written` block (C#: `LoadAsync` and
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
}

#[derive(Default)]
struct State {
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
        let Some(file) = &self.file else { return Ok(()) };
        let bytes = match fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.inner.saving_blocked.store(false, Ordering::SeqCst);
                return Ok(());
            }
            Err(error) => {
                self.block_saving();
                return Err(format!("{} could not be read: {error}", file.display()));
            }
        };
        self.inner.saving_blocked.store(false, Ordering::SeqCst);
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let Ok(parsed) = serde_json::from_str::<OrderedMap<Option<Draft>>>(text) else { return Ok(()) };
        let mut state = self.inner.state();
        for (key, draft) in parsed.0 {
            let Some(draft) = draft.filter(|draft| !draft.text.is_empty()) else { continue };
            let key = PathKeys::normalize(&key);
            let folded = PathKeys::fold(&key);
            if !state.drafts.contains_key(&folded) {
                let sequence = state.next_sequence;
                state.next_sequence += 1;
                state.drafts.insert(folded, Entry { key, draft, sequence });
            }
        }
        Ok(())
    }

    /// The saved drafts are not known (the file could not be read, or the read failed): nothing is written until a
    /// load succeeds, so that the messages of other checkouts in the file are not lost.
    pub fn block_saving(&self) {
        self.inner.saving_blocked.store(true, Ordering::SeqCst);
        self.inner.state().timer = None;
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
                if state.drafts.remove(&folded).is_none() {
                    return;
                }
            } else {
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

    /// Removes the drafts of every checkout of a repository: its main checkout (Git directory = common directory) and
    /// its linked worktrees (`<common>/worktrees/<name>`). Returns how many were removed.
    pub fn remove_repository(&self, common_directory: &str) -> usize {
        let common = PathKeys::normalize(common_directory);
        let sep = std::path::MAIN_SEPARATOR;
        let linked = format!("{common}{sep}worktrees{sep}");
        let removed = {
            let mut state = self.inner.state();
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
        if self.is_saving_blocked() {
            return;
        }
        {
            let mut state = self.inner.state();
            state.timer = None;
            state.pending = Some(snapshot(&state));
        }
        self.inner.write();
    }

    /// Returns when the scheduled writes (if any) have finished. For tests.
    pub fn when_written(&self) {
        let handles: Vec<JoinHandle<()>> = std::mem::take(&mut *self.inner.writers.lock().unwrap());
        for handle in handles {
            let _ = handle.join();
        }
    }

    fn schedule_save(&self) {
        if self.file.is_none() || self.is_saving_blocked() {
            return;
        }
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        let mut state = self.inner.state();
        state.timer = Some(self.clock.timer(
            Self::SAVE_DELAY,
            Box::new(move || {
                let Some(inner) = weak.upgrade() else { return };
                if inner.saving_blocked.load(Ordering::SeqCst) {
                    return;
                }
                {
                    let mut state = inner.state();
                    state.pending = Some(snapshot(&state));
                }
                let writer = inner.clone();
                if let Ok(handle) =
                    thread::Builder::new().name("sgd-drafts-writer".into()).spawn(move || writer.write())
                {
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

static TEMPORARY_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Inner {
    /// The state, also after a panic in a thread that held it (a draft is a convenience; the next keystroke must not
    /// panic because of an earlier one).
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) {
        let _serial = self.write_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = self.state().pending.take();
        if self.saving_blocked.load(Ordering::SeqCst) {
            return;
        }
        let (Some(snapshot), Some(file)) = (snapshot, &self.file) else { return };
        // Errors are ignored, as in C#: drafts are a convenience.
        let _ = write_once(file, &snapshot);
    }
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
        fs::remove_dir(&file).unwrap();
        let saved = r#"{ "ONE": { "Text": "unsent message", "Updated": "2026-12-16T10:00:00+00:00" } }"#
            .replace("ONE", &first.replace('\\', "\\\\"));
        fs::write(&file, &saved).unwrap();
        store.flush();
        store.set(&second, "typed again");
        store.when_written();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            saved,
            "the file was written while the saved drafts were unknown"
        );
        // a load that succeeds merges the file in and lets the store write again
        store.load().unwrap();
        assert!(!store.is_saving_blocked());
        assert_eq!(store.get(&first), "unsent message");
        assert_eq!(store.get(&second), "typed again");
        store.flush();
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
        store.block_saving();
        store.set("a", "text");
        store.flush();
        assert!(!file.exists());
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
}
