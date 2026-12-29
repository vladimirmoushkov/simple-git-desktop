//! Port of `Settings/SettingsStore.cs`.
//!
//! Loads and saves `AppSettings`. `load` runs once, off the UI thread. `update` runs on the UI thread: it changes the
//! current settings, takes a JSON snapshot there and hands it to one background writer, which writes atomically (temp
//! file, flush, rename) and only the newest snapshot when several are queued.
//!
//! A file that is not valid JSON is kept as `*.corrupt-<timestamp>` and reported, never silently overwritten. A file
//! that exists but cannot be read makes the store read-only for the session.
//!
//! Deviations from C#: `load` and `flush` block (C#: `Load` blocks, `FlushAsync` returns a `Task`; callers run them
//! on a worker); the store is a plain struct that a GPUI entity may own: `update_in` also emits `SettingsChanged` and
//! notifies, and `subscribe_changed` and `on_write_failed` take the place of the C# events; the time source is a
//! `Clock`.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use gpui::{Context, EventEmitter};

use super::app_settings::{AppSettings, RecentRepository, WindowPlacement};
use super::path_keys::PathKeys;
use super::settings_location::{SettingsLocation, SettingsProblem};
use crate::threading::{Clock, SystemClock};
use sgd_core::RepositoryLocation;

/// Emitted by `SettingsStore::update_in` after the settings changed.
pub struct SettingsChanged;

impl EventEmitter<SettingsChanged> for SettingsStore {}

type WriteFailedHandler = Arc<dyn Fn(&SettingsProblem) + Send + Sync>;

/// C#: `SettingsStore`.
pub struct SettingsStore {
    location: SettingsLocation,
    clock: Arc<dyn Clock>,
    current: AppSettings,
    imported_from_pre_release: bool,
    imported_from_r32: bool,
    is_read_only: bool,
    changed: Vec<Box<dyn Fn()>>,
    writer: Arc<Writer>,
}

/// The background writer's state, shared with its thread.
struct Writer {
    file: PathBuf,
    gate: Mutex<WriterState>,
    idle: Condvar,
    problem: Mutex<Option<SettingsProblem>>,
    write_failed: Mutex<Vec<WriteFailedHandler>>,
}

#[derive(Default)]
struct WriterState {
    pending: Option<String>,
    writing: bool,
    /// The snapshot the writer is writing now, so that a panic can put it back into `pending`.
    in_flight: Option<String>,
}

impl SettingsStore {
    pub const RECENT_LIMIT: usize = 20;

    /// How long a save keeps retrying the replace of the file while something holds it (25 ms doubling to 400 ms).
    pub const REPLACE_RETRY_MILLISECONDS: u64 = 2_000;

    pub fn new(location: SettingsLocation) -> Self {
        Self::with_clock(location, Arc::new(SystemClock))
    }

    pub fn with_clock(location: SettingsLocation, clock: Arc<dyn Clock>) -> Self {
        let writer = Arc::new(Writer {
            file: location.file.clone(),
            gate: Mutex::new(WriterState::default()),
            idle: Condvar::new(),
            problem: Mutex::new(None),
            write_failed: Mutex::new(Vec::new()),
        });
        SettingsStore {
            location,
            clock,
            current: AppSettings::default(),
            imported_from_pre_release: false,
            imported_from_r32: false,
            is_read_only: false,
            changed: Vec::new(),
            writer,
        }
    }

    pub fn location(&self) -> &SettingsLocation {
        &self.location
    }

    /// The settings in use. Read and change them on the UI thread only, through `update`.
    pub fn current(&self) -> &AppSettings {
        &self.current
    }

    /// Set when the file was corrupt, unreadable, or the last write failed.
    pub fn problem(&self) -> Option<SettingsProblem> {
        self.writer.problem.lock().unwrap().clone()
    }

    /// True when this run adopted the pre-release builds' settings because the settings file did not exist yet.
    pub fn imported_from_pre_release(&self) -> bool {
        self.imported_from_pre_release
    }

    /// True when this run adopted R32's settings because neither the settings file nor the pre-release one existed.
    pub fn imported_from_r32(&self) -> bool {
        self.imported_from_r32
    }

    /// True when the file exists but could not be read: changes stay in memory and are never written.
    pub fn is_read_only(&self) -> bool {
        self.is_read_only
    }

    /// Calls `callback` on the caller's thread after `update` changed the settings (C#: `Changed`).
    pub fn subscribe_changed(&mut self, callback: impl Fn() + 'static) {
        self.changed.push(Box::new(callback));
    }

    /// Calls `callback` on the writer thread when a write fails (C#: `WriteFailed`).
    pub fn on_write_failed(&self, callback: impl Fn(&SettingsProblem) + Send + Sync + 'static) {
        self.writer.write_failed.lock().unwrap().push(Arc::new(callback));
    }

    /// Reads the file, or on the first run imports the pre-release builds' file, else R32's (Windows). Blocking: call
    /// it off the UI thread.
    pub fn load(&mut self) -> &AppSettings {
        let file = self.location.file.clone();
        let text = match read_shared(&file) {
            Ok(text) => text,
            Err(error) => {
                self.is_read_only = true;
                self.set_problem(SettingsProblem {
                    message: format!(
                        "The settings file {} could not be read ({error}). Changes are kept until the app closes but are not saved.",
                        file.display()
                    ),
                    preserved_path: None,
                });
                self.current = AppSettings::default();
                return &self.current;
            }
        };

        if let Some(text) = text {
            if let Ok(settings) = AppSettings::parse(&text) {
                self.current = settings;
                return &self.current;
            }
            let preserved = self.preserve(&file);
            let problem = match &preserved {
                Some(path) => SettingsProblem {
                    message: format!(
                        "The settings file was damaged. It was kept as {} and default settings are in use.",
                        path.display()
                    ),
                    preserved_path: preserved.clone(),
                },
                None => SettingsProblem {
                    message: format!(
                        "The settings file {} was damaged and could not be set aside. Default settings are in use and are not saved.",
                        file.display()
                    ),
                    preserved_path: None,
                },
            };
            self.set_problem(problem);
            if preserved.is_none() {
                self.is_read_only = true;
            }
            self.current = AppSettings::default();
            return &self.current;
        }

        // First run: the older files are only read. A missing or unusable one is skipped, never repaired or set aside.
        if let Some(imported) = self.location.pre_release_import.as_deref().and_then(try_import) {
            self.imported_from_pre_release = true;
            return self.adopt(imported);
        }
        if let Some(imported) = self.location.r32_import.as_deref().and_then(try_import) {
            self.imported_from_r32 = true;
            return self.adopt(imported);
        }
        self.current = AppSettings::default();
        &self.current
    }

    /// Uses imported settings and saves them to `location.file`, so the import happens once.
    fn adopt(&mut self, imported: AppSettings) -> &AppSettings {
        self.current = imported;
        let snapshot = self.current.serialize();
        self.writer.schedule(snapshot);
        &self.current
    }

    /// Changes the settings and schedules a save. UI thread.
    pub fn update(&mut self, change: impl FnOnce(&mut AppSettings)) {
        change(&mut self.current);
        self.current.normalize();
        let snapshot = self.current.serialize();
        if !self.is_read_only {
            self.writer.schedule(snapshot);
        }
        for callback in &self.changed {
            callback();
        }
    }

    /// `update` for a store that lives in an entity: also emits `SettingsChanged` and notifies the observers.
    pub fn update_in(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut AppSettings)) {
        self.update(change);
        cx.emit(SettingsChanged);
        cx.notify();
    }

    /// Saves the closed window's entry and returns when it is written. Another window of the app may have saved since
    /// this one read the file, so what the file holds now is taken and only the entry changes. Blocking.
    pub fn save_window(&mut self, window: WindowPlacement) {
        self.writer.flush();
        if !self.is_read_only
            && self.problem().is_none()
            && let Ok(Some(text)) = read_shared(&self.location.file)
            && let Ok(on_disk) = AppSettings::parse(&text)
        {
            self.current = on_disk;
        }
        self.update(|settings| settings.window = Some(window));
        self.writer.flush();
    }

    /// Returns when every scheduled snapshot has been written (or has failed). A snapshot kept after a failed write is
    /// tried again first. Blocking.
    pub fn flush(&self) {
        self.writer.flush();
    }

    /// Registers a checkout as R32 does: one entry per common directory, moved to the front, alias kept, at most
    /// `RECENT_LIMIT` entries. Nothing is saved when the front entry is already identical.
    pub fn remember_recent(&mut self, location: &RepositoryLocation, main_path: &str) -> bool {
        let common = location.common_directory.to_string_lossy().into_owned();
        let command = location.command_directory().to_string_lossy().into_owned();
        let existing =
            self.current.recent.iter().find(|entry| PathKeys::same(Some(&entry.common_directory), Some(&common)));
        let main = if !main_path.is_empty() {
            main_path.to_string()
        } else {
            existing.map(|entry| entry.main_path.clone()).unwrap_or_else(|| command.clone())
        };
        let updated =
            RecentRepository::new(common.clone(), main, command, existing.and_then(|entry| entry.alias.as_deref()));
        if self.current.recent.first() == Some(&updated) {
            return false;
        }
        self.update(|settings| {
            settings.recent.retain(|entry| !PathKeys::same(Some(&entry.common_directory), Some(&common)));
            settings.recent.insert(0, updated);
            settings.recent.truncate(Self::RECENT_LIMIT);
        });
        true
    }

    /// Removes every entry with this common directory. Returns false when there was none.
    pub fn remove_recent(&mut self, common_directory: &str) -> bool {
        if !self
            .current
            .recent
            .iter()
            .any(|entry| PathKeys::same(Some(&entry.common_directory), Some(common_directory)))
        {
            return false;
        }
        self.update(|settings| {
            settings.recent.retain(|entry| !PathKeys::same(Some(&entry.common_directory), Some(common_directory)));
        });
        true
    }

    fn set_problem(&self, problem: SettingsProblem) {
        *self.writer.problem.lock().unwrap() = Some(problem);
    }

    // ------------------------------------------------------------------ preserving a damaged file

    /// Renames a damaged file to `<file>.corrupt-<UTC timestamp>[-n]`; `None` if that fails.
    fn preserve(&self, file: &Path) -> Option<PathBuf> {
        let stamp = self.clock.now().format("%Y%m%dT%H%M%SZ").to_string();
        for attempt in 0..100 {
            let suffix =
                if attempt == 0 { format!("corrupt-{stamp}") } else { format!("corrupt-{stamp}-{}", attempt + 1) };
            let mut name = file.as_os_str().to_owned();
            name.push(".");
            name.push(suffix);
            let target = PathBuf::from(name);
            if target.exists() {
                continue;
            }
            match fs::rename(file, &target) {
                Ok(()) => return Some(target),
                Err(_) if target.exists() => {}
                Err(_) => return None,
            }
        }
        None
    }
}

// ------------------------------------------------------------------ reading

/// `None` when the file does not exist. Windows opens it shared, so another client writing it is never blocked.
fn read_shared(file: &Path) -> io::Result<Option<String>> {
    match fs::read(file) {
        Ok(bytes) => Ok(Some(decode(&bytes))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Text as `StreamReader` reads it with BOM detection: UTF-8 (the default; invalid bytes become U+FFFD) or UTF-16.
fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let utf16 = |rest: &[u8], big_endian: bool| {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if big_endian { u16::from_be_bytes([pair[0], pair[1]]) } else { u16::from_le_bytes([pair[0], pair[1]]) }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, false);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, true);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// An older file (pre-release or R32), read without writing, renaming or locking it. `None` when missing or unusable.
fn try_import(file: &Path) -> Option<AppSettings> {
    let text = read_shared(file).ok()??;
    AppSettings::parse(&text).ok()
}

// ------------------------------------------------------------------ writing

impl Writer {
    fn schedule(self: &Arc<Self>, snapshot: String) {
        let mut state = self.gate.lock().unwrap();
        state.pending = Some(snapshot);
        self.start_if_idle(&mut state);
    }

    fn start_if_idle(self: &Arc<Self>, state: &mut WriterState) {
        if state.writing {
            return;
        }
        state.writing = true;
        let writer = self.clone();
        let spawned = thread::Builder::new().name("sgd-settings-writer".into()).spawn(move || {
            // A panic ends only this thread, but `writing` would stay set: every later save would wait for a writer
            // that is gone, and `flush` (on the UI thread, when the app closes) would wait for ever.
            let again = writer.clone();
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || writer.write_loop())).is_err() {
                again.stopped_by_panic();
            }
        });
        if spawned.is_err() {
            state.writing = false;
        }
    }

    fn flush(self: &Arc<Self>) {
        let mut state = self.gate.lock().unwrap();
        if !state.writing && state.pending.is_some() {
            self.start_if_idle(&mut state);
        }
        while state.writing {
            state = self.idle.wait(state).unwrap();
        }
    }

    fn write_loop(self: Arc<Self>) {
        loop {
            let snapshot = {
                let mut state = self.gate.lock().unwrap();
                match state.pending.take() {
                    Some(snapshot) => {
                        state.in_flight = Some(snapshot.clone());
                        snapshot
                    }
                    None => {
                        state.in_flight = None;
                        state.writing = false;
                        self.idle.notify_all();
                        return;
                    }
                }
            };
            let Err(error) = write_atomic(&self.file, &snapshot) else {
                self.gate.lock().unwrap().in_flight = None;
                continue;
            };
            let problem = SettingsProblem {
                message: format!("Settings could not be saved to {}: {error}", self.file.display()),
                preserved_path: None,
            };
            *self.problem.lock().unwrap() = Some(problem.clone());
            let handlers: Vec<WriteFailedHandler> = self.write_failed.lock().unwrap().clone();
            for handler in handlers {
                handler(&problem);
            }
            let mut state = self.gate.lock().unwrap();
            state.in_flight = None;
            // A save is never lost: a newer snapshot already waiting is the retry; otherwise this one is kept and
            // written by the next save (or flush).
            if state.pending.is_some() {
                continue;
            }
            state.pending = Some(snapshot);
            state.writing = false;
            self.idle.notify_all();
            return;
        }
    }
}

impl Writer {
    /// The writer thread ended by a panic: the save is reported as failed (it was not written), the next save starts
    /// a new writer, and everything that waits for this one is let go.
    fn stopped_by_panic(&self) {
        let problem = SettingsProblem {
            message: format!(
                "Settings could not be saved to {}: an internal error stopped the save.",
                self.file.display()
            ),
            preserved_path: None,
        };
        *self.problem.lock().unwrap_or_else(PoisonError::into_inner) = Some(problem.clone());
        let handlers: Vec<WriteFailedHandler> =
            self.write_failed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for handler in handlers {
            // A handler that panics must not keep the others from hearing of it.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(&problem)));
        }
        let mut state = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        // The snapshot that was being written is kept, as after an error of the file system: a newer one already
        // waiting is the retry, otherwise the next save (or the flush when the app closes) writes this one.
        if let Some(snapshot) = state.in_flight.take()
            && state.pending.is_none()
        {
            state.pending = Some(snapshot);
        }
        state.writing = false;
        self.idle.notify_all();
    }
}

static TEMPORARY_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `snapshot` to a temporary file in the same folder, flushes it to disk and renames it over `file`.
fn write_atomic(file: &Path, snapshot: &str) -> io::Result<()> {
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
        stream.sync_all()?;
        drop(stream);
        // A reader (R32, an indexer, antivirus) holding the file open makes the replace fail for a moment on
        // Windows; retry with back-off (25 ms doubling to 400 ms, about 2 s in all) instead of losing the update.
        let mut waited = 0;
        let mut delay = 25;
        loop {
            match fs::rename(&temporary, file) {
                Ok(()) => return Ok(()),
                Err(error) if waited + delay <= SettingsStore::REPLACE_RETRY_MILLISECONDS => {
                    let _ = error;
                    thread::sleep(Duration::from_millis(delay));
                    waited += delay;
                    delay = (delay * 2).min(400);
                }
                Err(error) => return Err(error),
            }
        }
    })();
    let _ = fs::remove_file(&temporary);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{OsFamily, OsInfo, ThemePreference};
    use crate::settings::app_settings::{GitAuthenticationKind, GitIdentity, WindowPlacement};
    use chrono::{TimeZone, Utc};
    use gpui::AppContext as _;
    use std::sync::atomic::AtomicUsize;
    use std::time::SystemTime;
    use tempfile::TempDir;

    // The pre-release builds' file: their own keys plus R32's.
    const PRE_RELEASE_JSON: &str = r#"
        {
          "GitPath": "/usr/bin/git",
          "Theme": "Dark",
          "SidebarWidth": 360,
          "Recent": [
            { "CommonDirectory": "/home/a/orchard/.git", "MainPath": "/home/a/orchard", "CheckoutPath": "/home/a/orchard", "Alias": "orchard" }
          ]
        }
        "#;

    use crate::settings::test_fixtures::R32_JSON;

    fn root() -> TempDir {
        tempfile::Builder::new().prefix("simplegit-settings-tests-").tempdir().unwrap()
    }

    fn at(root: &TempDir, name: &str) -> PathBuf {
        root.path().join(name)
    }

    struct Snapshot {
        bytes: Vec<u8>,
        written: SystemTime,
    }

    /// Writes an older build's file with a fixed timestamp and returns what must stay as it is.
    fn freeze(file: &Path, text: &str) -> Snapshot {
        fs::write(file, text).unwrap();
        let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_704_164_645);
        fs::File::options().write(true).open(file).unwrap().set_modified(written).unwrap();
        Snapshot { bytes: fs::read(file).unwrap(), written }
    }

    fn assert_untouched(file: &Path, before: &Snapshot) {
        assert_eq!(fs::read(file).unwrap(), before.bytes);
        assert_eq!(fs::metadata(file).unwrap().modified().unwrap(), before.written);
    }

    fn files_matching(root: &TempDir, suffix: &str) -> Vec<String> {
        fs::read_dir(root.path())
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name.contains(suffix))
            .collect()
    }

    fn loaded(location: SettingsLocation) -> (SettingsStore, AppSettings) {
        let mut store = SettingsStore::new(location);
        let settings = store.load().clone();
        (store, settings)
    }

    // ------------------------------------------------------------------ import

    #[test]
    fn first_run_imports_r32_settings_without_touching_the_r32_file() {
        let root = root();
        let r32 = at(&root, "settings.json");
        let file = root.path().join("SimpleGitDesktop").join("settings.json");
        let before = freeze(&r32, R32_JSON);

        let (store, settings) = loaded(SettingsLocation::new(&file).with_r32_import(&r32));
        store.flush();

        assert!(store.imported_from_r32());
        assert!(!store.imported_from_pre_release());
        assert_eq!(store.problem(), None);
        assert_eq!(settings.git_path.as_deref(), Some(r"C:\Program Files\Git\cmd\git.exe"));
        assert_eq!(settings.recent.len(), 2);
        assert!(file.exists());
        assert_untouched(&r32, &before);

        // The second run reads the settings file and does not import again.
        let (again, again_settings) = loaded(SettingsLocation::new(&file).with_r32_import(&r32));
        assert_eq!(again_settings.recent.len(), 2);
        assert!(!again.imported_from_r32());
        assert_untouched(&r32, &before);
    }

    #[test]
    fn first_run_imports_the_pre_release_settings_once_without_touching_them() {
        let root = root();
        let pre_release = at(&root, "pre-release.json");
        let file = root.path().join("SimpleGitDesktop").join("settings.json");
        let before = freeze(&pre_release, PRE_RELEASE_JSON);

        let (store, settings) = loaded(SettingsLocation::new(&file).with_pre_release_import(&pre_release));
        store.flush();

        assert!(store.imported_from_pre_release());
        assert!(!store.imported_from_r32());
        assert_eq!(store.problem(), None);
        assert_eq!(settings.git_path.as_deref(), Some("/usr/bin/git"));
        assert_eq!(settings.theme, ThemePreference::Dark);
        assert_eq!(settings.recent.len(), 1);
        assert!(file.exists());
        assert_untouched(&pre_release, &before);

        // Later runs read the new file: what the older build writes afterwards is not imported again.
        let later = freeze(&pre_release, r#"{"GitPath":"written later by the older build"}"#);
        let (again, again_settings) = loaded(SettingsLocation::new(&file).with_pre_release_import(&pre_release));
        assert_eq!(again_settings.git_path.as_deref(), Some("/usr/bin/git"));
        assert!(!again.imported_from_pre_release());
        assert_untouched(&pre_release, &later);
    }

    #[test]
    fn pre_release_settings_win_over_r32_settings_and_neither_file_is_touched() {
        let root = root();
        let (r32, pre_release, file) = (at(&root, "r32.json"), at(&root, "pre-release.json"), at(&root, "new.json"));
        let r32_before = freeze(&r32, R32_JSON);
        let pre_release_before = freeze(&pre_release, PRE_RELEASE_JSON);

        let (store, settings) =
            loaded(SettingsLocation::new(&file).with_r32_import(&r32).with_pre_release_import(&pre_release));
        store.flush();

        assert!(store.imported_from_pre_release());
        assert!(!store.imported_from_r32());
        assert_eq!(settings.git_path.as_deref(), Some("/usr/bin/git"));
        assert_eq!(loaded(SettingsLocation::new(&file)).1.git_path.as_deref(), Some("/usr/bin/git"));
        assert_untouched(&r32, &r32_before);
        assert_untouched(&pre_release, &pre_release_before);
    }

    // C#: R32_settings_are_imported_when_the_pre_release_file_is_missing_or_unusable (both cases).
    #[test]
    fn r32_settings_are_imported_when_the_pre_release_file_is_missing_or_unusable() {
        for pre_release_text in [None, Some("{\"Recent\": [ {\"CommonDirectory\": ")] {
            let root = root();
            let (r32, pre_release, file) =
                (at(&root, "r32.json"), at(&root, "pre-release.json"), at(&root, "new.json"));
            let r32_before = freeze(&r32, R32_JSON);
            let pre_release_before = pre_release_text.map(|text| freeze(&pre_release, text));

            let (store, settings) =
                loaded(SettingsLocation::new(&file).with_r32_import(&r32).with_pre_release_import(&pre_release));
            store.flush();

            assert!(!store.imported_from_pre_release());
            assert!(store.imported_from_r32());
            assert_eq!(store.problem(), None);
            assert_eq!(settings.git_path.as_deref(), Some(r"C:\Program Files\Git\cmd\git.exe"));
            assert_untouched(&r32, &r32_before);
            match pre_release_before {
                Some(before) => assert_untouched(&pre_release, &before),
                None => assert!(!pre_release.exists()),
            }
            assert!(files_matching(&root, ".corrupt-").is_empty());
        }
    }

    #[test]
    fn existing_settings_are_never_replaced_by_an_import() {
        let root = root();
        let (r32, pre_release, file) = (at(&root, "r32.json"), at(&root, "pre-release.json"), at(&root, "new.json"));
        fs::write(&file, r#"{"GitPath":"mine"}"#).unwrap();
        let r32_before = freeze(&r32, R32_JSON);
        let pre_release_before = freeze(&pre_release, PRE_RELEASE_JSON);

        let (store, settings) =
            loaded(SettingsLocation::new(&file).with_r32_import(&r32).with_pre_release_import(&pre_release));
        assert_eq!(settings.git_path.as_deref(), Some("mine"));
        assert!(!store.imported_from_pre_release());
        assert!(!store.imported_from_r32());
        assert_untouched(&r32, &r32_before);
        assert_untouched(&pre_release, &pre_release_before);
    }

    #[test]
    fn the_resolved_location_imports_from_the_pre_release_folder_into_its_own_folder() {
        // This OS's real layout under a temporary home and local application data folder.
        let root = root();
        let home = at(&root, "home");
        let local = at(&root, "local");
        let location = SettingsLocation::resolve_with(
            &|_| None,
            OsInfo::current(),
            home.to_str().unwrap(),
            local.to_str().unwrap(),
        );
        let pre_release = location.pre_release_import.clone().unwrap();
        let old_folder = pre_release.parent().unwrap().to_path_buf();
        fs::create_dir_all(&old_folder).unwrap();
        let pre_release_before = freeze(&pre_release, PRE_RELEASE_JSON);
        let r32_before = location.r32_import.as_deref().map(|r32| (r32.to_path_buf(), freeze(r32, R32_JSON)));
        let list = |folder: &Path| {
            let mut names: Vec<String> =
                fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };
        let old_files = list(&old_folder);

        let (store, _) = loaded(location.clone());
        store.flush();

        assert!(store.imported_from_pre_release());
        assert_eq!(location.file, old_folder.parent().unwrap().join("SimpleGitDesktop").join("settings.json"));
        assert_eq!(loaded(SettingsLocation::new(&location.file)).1.git_path.as_deref(), Some("/usr/bin/git"));
        assert_untouched(&pre_release, &pre_release_before);
        if let Some((path, before)) = &r32_before {
            assert_untouched(path, before);
        }
        assert_eq!(list(&old_folder), old_files); // nothing added there
    }

    #[test]
    fn missing_files_give_defaults_without_a_problem() {
        let root = root();
        let location = SettingsLocation::new(at(&root, "none.json"))
            .with_r32_import(at(&root, "also-none.json"))
            .with_pre_release_import(at(&root, "none-either.json"));
        let (store, settings) = loaded(location);
        assert_eq!(store.problem(), None);
        assert!(!store.imported_from_r32());
        assert!(!store.imported_from_pre_release());
        assert!(!store.is_read_only());
        assert!(settings.recent.is_empty());
        assert_eq!(settings.theme, ThemePreference::System);
    }

    // ------------------------------------------------------------------ round trip

    #[test]
    fn r32_shaped_settings_round_trip_with_unknown_properties_and_normalised_keys() {
        let root = root();
        let file = at(&root, "settings.json");
        fs::write(&file, R32_JSON).unwrap();
        let (mut store, settings) = loaded(SettingsLocation::new(&file));

        assert_eq!(settings.remote_authentications[0].authentication.kind, GitAuthenticationKind::OpenSshKey);
        assert_eq!(settings.remote_authentications[0].authentication.key_path.as_deref(), Some(r"C:\keys\id"));
        let key = PathKeys::normalize("C:/dev/orchard/.git/");
        assert!(settings.author_by_repository.contains_key(&key));
        if OsInfo::current() != OsFamily::Linux {
            assert!(settings.author_by_repository.contains_key(&key.to_uppercase()));
        }
        assert_eq!(settings.theme, ThemePreference::System);

        store.update(|s| {
            s.theme = ThemePreference::Dark;
            s.sidebar_width = Some(400.0);
            s.window =
                Some(WindowPlacement { x: 10.0, y: 20.0, width: 1270.0, height: 810.0, maximized: true, scale: None });
        });
        store.flush();

        let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(json["RemoteAuthentications"][0]["Authentication"]["Kind"], 2); // number, as R32 writes it
        assert_eq!(json["Theme"], "Dark");
        assert_eq!(json["FutureSetting"]["Value"], "kept");
        assert_eq!(json["Recent"][0]["Alias"], "orchard");

        let (_, reread) = loaded(SettingsLocation::new(&file));
        assert_eq!(reread.theme, ThemePreference::Dark);
        assert_eq!(
            reread.window,
            Some(WindowPlacement { x: 10.0, y: 20.0, width: 1270.0, height: 810.0, maximized: true, scale: None })
        );
        assert_eq!(reread.sidebar_width, Some(400.0));
        assert!(reread.extra_value("FutureSetting").is_some());
        assert_eq!(reread.default_author_name.as_deref(), Some("Alex Morgan"));
        assert_eq!(reread.author_profiles.len(), 1);
    }

    #[test]
    fn unknown_theme_values_read_as_system() {
        for value in ["\"Purple\"", "3", "null"] {
            let root = root();
            let file = at(&root, "settings.json");
            fs::write(&file, format!(r#"{{"Theme":{value},"Recent":[]}}"#)).unwrap();
            let (store, settings) = loaded(SettingsLocation::new(&file));
            assert_eq!(settings.theme, ThemePreference::System);
            assert_eq!(store.problem(), None);
        }
    }

    // ------------------------------------------------------------------ atomic writes

    #[test]
    fn concurrent_updates_leave_only_the_latest_snapshot_and_no_temp_files() {
        let root = root();
        let file = at(&root, "settings.json");
        let mut store = SettingsStore::new(SettingsLocation::new(&file));
        store.load();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let reader = {
            let (file, stop, reads) = (file.clone(), stop.clone(), reads.clone());
            thread::spawn(move || {
                // Readers never see a partial file.
                while !stop.load(Ordering::SeqCst) {
                    if let Ok(text) = fs::read_to_string(&file) {
                        serde_json::from_str::<serde_json::Value>(&text).expect("a partial settings file was read");
                        reads.fetch_add(1, Ordering::SeqCst);
                    }
                    // A short pause, as a real reader leaves: a loop that never lets go held the file for every retry.
                    thread::sleep(Duration::from_millis(2));
                }
            })
        };

        for index in 0..200 {
            store.update(|s| s.git_path = Some(format!("git-{index}")));
            if index % 20 == 0 {
                thread::yield_now();
            }
        }
        store.flush();
        stop.store(true, Ordering::SeqCst);
        reader.join().unwrap();

        assert_eq!(loaded(SettingsLocation::new(&file)).1.git_path.as_deref(), Some("git-199"));
        assert!(files_matching(&root, ".tmp").is_empty());
        assert_eq!(store.problem(), None);
    }

    // C#: A_file_held_for_a_moment_is_still_replaced. Only Windows refuses to replace a file another process holds
    // open; the holder here opens it without sharing delete or write.
    #[cfg(windows)]
    #[test]
    fn a_file_held_for_a_moment_is_still_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = root();
        let file = at(&root, "settings.json");
        let mut store = SettingsStore::new(SettingsLocation::new(&file));
        store.load();
        store.update(|s| s.git_path = Some("before".into()));
        store.flush();

        let holder = fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap(); // FILE_SHARE_READ only
        // A thread of its own: with the thread pool busy (tests run in parallel and the save sleeps between retries) a
        // pool task could release the file after the save's 2 s of retries, as on a 4-core CI runner.
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(600));
            drop(holder);
        });
        store.update(|s| s.git_path = Some("after".into()));
        store.flush();
        release.join().unwrap();

        assert_eq!(store.problem(), None);
        assert_eq!(loaded(SettingsLocation::new(&file)).1.git_path.as_deref(), Some("after"));
        assert!(files_matching(&root, ".tmp").is_empty());
    }

    #[test]
    fn a_save_that_keeps_failing_is_reported_and_kept_for_the_next_save() {
        let root = root();
        let file = at(&root, "settings.json");
        let mut store = SettingsStore::new(SettingsLocation::new(&file));
        store.load();
        let reported: Arc<Mutex<Vec<SettingsProblem>>> = Arc::default();
        let sink = reported.clone();
        store.on_write_failed(move |problem| sink.lock().unwrap().push(problem.clone()));
        // A folder where the file goes: the replace fails on every OS for as long as it is there.
        fs::create_dir(&file).unwrap();
        store.update(|s| s.git_path = Some("kept".into()));
        store.flush();

        assert_eq!(reported.lock().unwrap().len(), 1);
        let message = store.problem().unwrap().message;
        assert!(message.starts_with(&format!("Settings could not be saved to {}", file.display())), "{message}");
        assert!(files_matching(&root, ".tmp").is_empty());

        // The next save writes it (here a flush; an update would write its newer snapshot).
        fs::remove_dir(&file).unwrap();
        store.flush();
        assert_eq!(loaded(SettingsLocation::new(&file)).1.git_path.as_deref(), Some("kept"));
        assert_eq!(reported.lock().unwrap().len(), 1);
        assert!(files_matching(&root, ".tmp").is_empty());
    }

    #[test]
    fn a_panic_in_the_writer_does_not_leave_a_save_waiting_for_ever() {
        let root = root();
        let file = at(&root, "settings.json");
        let mut store = SettingsStore::new(SettingsLocation::new(&file));
        store.load();
        let heard: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink = heard.clone();
        // The first handler panics (it runs on the writer thread, after the failed write); the second still hears.
        store.on_write_failed(|_| panic!("a handler that fails"));
        store.on_write_failed(move |problem| sink.lock().unwrap().push(problem.message.clone()));
        fs::create_dir(&file).unwrap();
        store.update(|s| s.git_path = Some("lost".into()));
        // Returns (a writer that panicked used to leave `writing` set, and this waited for ever).
        store.flush();
        assert!(store.problem().is_some());

        // The next save starts a new writer and writes.
        fs::remove_dir(&file).unwrap();
        store.update(|s| s.git_path = Some("after".into()));
        store.flush();
        assert_eq!(loaded(SettingsLocation::new(&file)).1.git_path.as_deref(), Some("after"));
        assert!(!heard.lock().unwrap().is_empty());
    }

    /// L4 of the review of the guards: after a panic in the writer the snapshot is put back into `pending`, as after an
    /// error of the file system, so that the flush at close writes it.
    #[test]
    fn a_save_that_the_writer_panicked_on_is_written_by_the_next_flush() {
        let root = root();
        let file = at(&root, "settings.json");
        let mut store = SettingsStore::new(SettingsLocation::new(&file));
        store.load();
        store.on_write_failed(|_| panic!("a handler that fails"));
        fs::create_dir(&file).unwrap();
        store.update(|s| s.git_path = Some("kept".into()));
        store.flush();
        assert!(store.problem().is_some());
        fs::remove_dir(&file).unwrap();
        // no newer save: the flush itself writes what the panicked writer had
        store.flush();
        assert_eq!(loaded(SettingsLocation::new(&file)).1.git_path.as_deref(), Some("kept"));
    }

    // ------------------------------------------------------------------ damaged and unreadable files

    #[test]
    fn corrupt_file_is_preserved_and_reported_then_a_fresh_file_is_saved() {
        let root = root();
        let (file, r32, pre_release) = (at(&root, "new.json"), at(&root, "r32.json"), at(&root, "pre-release.json"));
        fs::write(&r32, R32_JSON).unwrap();
        fs::write(&pre_release, PRE_RELEASE_JSON).unwrap();
        let damaged = "{\"Recent\": [ {\"CommonDirectory\": ";
        fs::write(&file, damaged).unwrap();
        let clock = FixedClock(Utc.with_ymd_and_hms(2026, 12, 5, 13, 14, 15).unwrap());
        let location = SettingsLocation::new(&file).with_r32_import(&r32).with_pre_release_import(&pre_release);

        let mut store = SettingsStore::with_clock(location, Arc::new(clock.clone()));
        let settings = store.load().clone();

        let preserved = at(&root, "new.json.corrupt-20261205T131415Z");
        let problem = store.problem().expect("a problem is reported");
        assert_eq!(problem.preserved_path.as_deref(), Some(preserved.as_path()));
        assert!(problem.message.contains(&preserved.display().to_string()));
        assert_eq!(fs::read_to_string(&preserved).unwrap(), damaged);
        assert!(!store.imported_from_r32()); // the user already had settings
        assert!(!store.imported_from_pre_release());
        assert!(settings.recent.is_empty());
        assert!(!store.is_read_only());

        store.update(|s| s.git_path = Some("fresh".into()));
        store.flush();
        assert_eq!(loaded(SettingsLocation::new(&file)).1.git_path.as_deref(), Some("fresh"));
        assert_eq!(fs::read_to_string(&preserved).unwrap(), damaged);

        // A second damaged file at the same second gets a counter suffix instead of replacing the first.
        fs::write(&file, "[1, 2]").unwrap();
        let mut second = SettingsStore::with_clock(SettingsLocation::new(&file), Arc::new(clock));
        second.load();
        let second_path = at(&root, "new.json.corrupt-20261205T131415Z-2");
        assert_eq!(second.problem().unwrap().preserved_path.as_deref(), Some(second_path.as_path()));
        assert_eq!(fs::read_to_string(&second_path).unwrap(), "[1, 2]");
    }

    #[derive(Clone)]
    struct FixedClock(chrono::DateTime<Utc>);

    impl Clock for FixedClock {
        fn now(&self) -> chrono::DateTime<Utc> {
            self.0
        }

        fn timer(&self, _: Duration, _: Box<dyn FnOnce() + Send>) -> crate::threading::TimerHandle {
            panic!("the settings store sets no timers")
        }
    }

    #[test]
    fn null_root_counts_as_corrupt() {
        let root = root();
        let file = at(&root, "settings.json");
        fs::write(&file, "null").unwrap();
        let (store, _) = loaded(SettingsLocation::new(&file));
        assert!(store.problem().and_then(|problem| problem.preserved_path).is_some());
        assert!(!file.exists());
    }

    // C#: Unreadable_file_makes_the_store_read_only. FileShare.None is advisory outside Windows; here the "file" is a
    // folder, which no OS reads (and which the corrupt-file path cannot be confused with: it is not renamed either).
    #[test]
    fn unreadable_file_makes_the_store_read_only() {
        let root = root();
        let file = at(&root, "settings.json");
        fs::create_dir(&file).unwrap();
        let mut store = SettingsStore::new(SettingsLocation::new(&file));
        store.load();
        assert!(store.is_read_only());
        let problem = store.problem().expect("a problem is reported");
        assert_eq!(problem.preserved_path, None);
        assert!(problem.message.starts_with(&format!("The settings file {} could not be read", file.display())));

        let changed = Arc::new(AtomicUsize::new(0));
        let counter = changed.clone();
        store.subscribe_changed(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        store.update(|s| s.git_path = Some("changed".into()));
        store.flush();
        assert_eq!(changed.load(Ordering::SeqCst), 1);
        assert_eq!(store.current().git_path.as_deref(), Some("changed"));
        assert!(file.is_dir()); // nothing was written over it
    }

    // ------------------------------------------------------------------ registry

    fn common(root: &TempDir, name: &str) -> PathBuf {
        root.path().join(name).join(".git")
    }

    fn main(root: &TempDir, name: &str) -> String {
        root.path().join(name).to_string_lossy().into_owned()
    }

    fn location(root: &TempDir, name: &str, checkout: Option<PathBuf>) -> RepositoryLocation {
        RepositoryLocation {
            common_directory: common(root, name),
            git_directory: common(root, name),
            worktree_path: Some(checkout.unwrap_or_else(|| root.path().join(name))),
            is_bare: false,
        }
    }

    #[test]
    fn remember_recent_follows_r32_rules() {
        let root = root();
        let file = at(&root, "settings.json");
        let mut store = SettingsStore::new(SettingsLocation::new(&file));
        store.load();

        for index in 0..25 {
            let name = format!("repo{index}");
            assert!(store.remember_recent(&location(&root, &name, None), &main(&root, &name)));
        }
        assert_eq!(store.current().recent.len(), SettingsStore::RECENT_LIMIT);
        assert_eq!(store.current().recent[0].common_directory, common(&root, "repo24").to_string_lossy());
        let repo4 = common(&root, "repo4").to_string_lossy().into_owned();
        assert!(store.current().recent.iter().all(|entry| entry.common_directory != repo4));

        // Alias is kept and the entry moves to the front (one entry per common directory).
        store.update(|s| s.recent[5].alias = Some("favourite".into()));
        let target = store.current().recent[5].common_directory.clone();
        let name = Path::new(&target).parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        let worktree = root.path().join(format!("wt-{name}"));
        assert!(store.remember_recent(&location(&root, &name, Some(worktree.clone())), &main(&root, &name)));
        assert_eq!(store.current().recent[0].alias.as_deref(), Some("favourite"));
        assert_eq!(store.current().recent[0].checkout_path, worktree.to_string_lossy());
        assert_eq!(store.current().recent.iter().filter(|entry| entry.common_directory == target).count(), 1);
        assert_eq!(store.current().recent.len(), SettingsStore::RECENT_LIMIT);

        // Identical front entry: no change, nothing saved.
        let changed = Arc::new(AtomicUsize::new(0));
        let counter = changed.clone();
        store.subscribe_changed(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        assert!(!store.remember_recent(&location(&root, &name, Some(worktree)), &main(&root, &name)));
        assert_eq!(changed.load(Ordering::SeqCst), 0);

        // An empty main path keeps the saved one.
        assert!(store.remember_recent(&location(&root, &name, None), ""));
        assert_eq!(store.current().recent[0].main_path, main(&root, &name));

        let probe = if OsInfo::current() != OsFamily::Linux { target.to_uppercase() } else { target.clone() };
        assert!(store.remove_recent(&probe));
        assert!(store.current().recent.iter().all(|entry| entry.common_directory != target));
        assert!(!store.remove_recent(&target));

        store.flush();
        assert_eq!(loaded(SettingsLocation::new(&file)).1.recent.len(), 19);
    }

    // The entity form: update_in emits and notifies.
    #[gpui::test]
    fn update_in_emits_settings_changed_and_notifies(cx: &mut gpui::TestAppContext) {
        let root = root();
        let store = cx.new(|_| SettingsStore::new(SettingsLocation::new(at(&root, "settings.json"))));
        let emitted = Arc::new(AtomicUsize::new(0));
        let counter = emitted.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&store, move |_, _: &SettingsChanged, _| {
                counter.fetch_add(1, Ordering::SeqCst);
            })
        });
        store.update(cx, |store, cx| store.update_in(cx, |s| s.git_path = Some("x".into())));
        cx.run_until_parked();
        assert_eq!(emitted.load(Ordering::SeqCst), 1);
        store.read_with(cx, |store, _| {
            assert_eq!(store.current().git_path.as_deref(), Some("x"));
            store.flush();
        });
        assert_eq!(loaded(SettingsLocation::new(at(&root, "settings.json"))).1.git_path.as_deref(), Some("x"));
    }

    #[test]
    fn identity_fields_read_from_r32_json_are_complete() {
        let settings = AppSettings::parse(R32_JSON).unwrap();
        assert_eq!(settings.author_profiles, vec![GitIdentity::new("Alex Morgan", "alex@example.invalid")]);
        assert!(settings.author_profiles[0].is_complete());
    }
}
