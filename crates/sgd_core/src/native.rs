//! The in-process route: libgit2 through the `git2` crate. Ports `RouteSelector.cs`, `GitReadOptions.cs`,
//! `NativeRepositoryPool.cs`, `GitIndexFile.cs` and the native parts of `GitRepository.WorkspaceStatus.cs` and
//! `GitRepository.CommitRead.cs`, with the same conditions: a read the in-process route cannot prove identical to
//! Git's own answer returns `None`, and the caller runs the command route instead.

use crate::Git;
use crate::ancestry::{Ancestry, Range};
use crate::cancel::{Cancel, Cancelled, StopWhen};
use crate::config_value;
use crate::ignored_submodules::{self, Hidden, Ignore, Submodules};
use crate::model::*;
use crate::native_diff_drivers::{ContentRule, DiffDrivers};
use crate::native_renames::{Candidate, Files, Origin, find_source, pair_renames};
use crate::native_rows::{Found, Row, Trees};
use crate::native_write::remote_rules::Upstreams;
use crate::object_id::{Format, IdSet};
use crate::parse::{InProgress, in_progress};
use crate::paths::trim_separators;
use crate::process::{Decline, OrDecline, full_path};
use crate::submodule_folder::{Stands, SubmoduleFolder};
use git2::{Delta, Oid, Repository, StatusOptions};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How a read is performed (C#: `ReadRoute`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadRoute {
    Auto,
    /// In-process libgit2, with the usual guards (falls back to Git when a guard fails).
    Native,
    /// A new Git process per request.
    Command,
}

/// Strategy switches (C#: `GitReadOptions`). The defaults are the measured choices.
#[derive(Debug, Clone, Copy)]
pub struct ReadOptions {
    pub status: ReadRoute,
    pub history: ReadRoute,
    pub commit_files: ReadRoute,
    /// Patches and blob sides (C#: `Patch`; Command skips the in-process attempt).
    pub patch: ReadRoute,
    /// HEAD and its upstream for the sync ranges: in-process unless forced to Command (C#: `SyncTips`).
    pub sync_tips: ReadRoute,
    /// The stash list: in-process from the stash reflog unless forced to Command (C#: `Stash`).
    pub stash: ReadRoute,
    /// Branches, worktrees and remotes: in-process unless forced to `Command` (C#: `Inventory`).
    pub inventory: ReadRoute,
    /// Reuse the unpushed-commits answer while HEAD, references and configuration are unchanged
    /// (C#: `CacheUnpushed`).
    pub cache_unpushed: bool,
    /// Largest index (entry count) for which the workspace status may be read in-process (C#: 12,000). Above it
    /// Git's own status was faster on every measured repository.
    pub native_status_entry_limit: usize,
    /// Largest side (bytes) of a patch made in-process (C#: `NativePatchByteLimit`, 512 KiB; 4 MiB measured in the Rust edition).
    pub native_patch_byte_limit: u64,
}

impl Default for ReadOptions {
    fn default() -> Self {
        ReadOptions {
            status: ReadRoute::Auto,
            history: ReadRoute::Auto,
            commit_files: ReadRoute::Auto,
            patch: ReadRoute::Auto,
            sync_tips: ReadRoute::Auto,
            stash: ReadRoute::Auto,
            inventory: ReadRoute::Auto,
            cache_unpushed: true,
            native_status_entry_limit: 12_000,
            native_patch_byte_limit: crate::native_patch::NATIVE_PATCH_BYTE_LIMIT,
        }
    }
}

pub(crate) const SMALL_WORKING_FILE_LIMIT: u64 = 64 * 1024;

pub(crate) struct Native {
    pub routes: RouteSelector,
    pool: Pool,
    pub indexes: crate::index::IndexCache,
    pub abbreviations: crate::patchformat::AbbreviationCache,
    /// libgit2 handles opened so far (tests; C#: `NativeHandlesOpened`).
    pub opened: AtomicUsize,
    /// One status scan per checkout at a time, one waiting (`scan_gate`).
    pub scans: crate::scan_gate::ScanGate,
    /// Digests of LFS files in the working folder (`native_lfs`).
    pub lfs: crate::native_lfs::LfsCache,
    /// Working files that were read and found the same (`native_notes`).
    pub notes: crate::native_notes::Notes,
    /// The last status of the checkouts read incrementally (`native_incremental`).
    pub statuses: crate::native_incremental::StatusCache,
}

impl std::fmt::Debug for Native {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Native")
    }
}

impl Native {
    /// Closes the idle handles (C#: `NativeRepositoryPool.Release`).
    pub fn release_handles(&self) {
        self.pool.release();
    }

    /// Closes the idle handles that read objects from this folder; one in use is closed when it is given back.
    pub fn release_objects(&self, objects: &Path) {
        self.pool.release_objects(objects);
    }

    pub fn new() -> Self {
        Native {
            routes: RouteSelector::new(100.0),
            pool: Pool::new(IDLE_LIFETIME),
            indexes: Default::default(),
            abbreviations: Default::default(),
            opened: AtomicUsize::new(0),
            scans: Default::default(),
            lfs: Default::default(),
            notes: Default::default(),
            statuses: Default::default(),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// RouteSelector.cs

/// Per-repository choice between an in-process read and Git's own command, by measurement. The cheaper route
/// (exponentially weighted mean of observed wall times) is used; the other is re-measured every 16 reads. A native
/// read that declines counts as infinitely slow until the next probe. The first native read is a warm-up: the next
/// one replaces it before the routes are compared.
#[derive(Debug)]
pub(crate) struct RouteSelector {
    native_fast_enough_ms: f64,
    repositories: Mutex<HashMap<String, Timings>>,
}

#[derive(Debug, Default)]
struct Timings {
    native: Option<f64>,
    command: Option<f64>,
    reads: u32,
    native_samples: u32,
}

const PROBE_INTERVAL: u32 = 16;
const WEIGHT: f64 = 0.3;

impl RouteSelector {
    pub fn new(native_fast_enough_ms: f64) -> Self {
        RouteSelector { native_fast_enough_ms, repositories: Mutex::new(HashMap::new()) }
    }

    pub fn prefer_native(&self, key: &str) -> bool {
        let mut map = self.repositories.lock().unwrap();
        let timings = map.entry(key.to_string()).or_default();
        timings.reads += 1;
        let read = timings.reads;
        let Some(native) = timings.native else { return true };
        // Measure native once more after the warm-up read (a declined read is a guard, not a timing).
        if timings.native_samples == 1 && !native.is_infinite() {
            return true;
        }
        // A process-based read cannot be faster than starting a process; do not probe it then.
        if native <= self.native_fast_enough_ms {
            return true;
        }
        let Some(command) = timings.command else { return false };
        let prefer_native = native <= command;
        if read.is_multiple_of(PROBE_INTERVAL) { !prefer_native } else { prefer_native }
    }

    pub fn record(&self, key: &str, native: bool, milliseconds: f64) {
        let mut map = self.repositories.lock().unwrap();
        let timings = map.entry(key.to_string()).or_default();
        if native {
            timings.native_samples += 1;
            timings.native = match timings.native {
                Some(warm_up) if timings.native_samples == 2 && !warm_up.is_infinite() => Some(milliseconds),
                previous => Some(blend(previous, milliseconds)),
            };
        } else {
            timings.command = Some(blend(timings.command, milliseconds));
        }
    }
}

impl RouteSelector {
    /// The measured times of `key` in milliseconds: (native, command). C#: `Snapshot`, for the tests.
    #[cfg(test)]
    pub(crate) fn snapshot(&self, key: &str) -> (Option<f64>, Option<f64>) {
        let map = self.repositories.lock().unwrap();
        map.get(key).map_or((None, None), |timings| (timings.native, timings.command))
    }
}

fn blend(previous: Option<f64>, sample: f64) -> f64 {
    match previous {
        Some(value) if !value.is_infinite() => value + WEIGHT * (sample - value),
        _ => sample,
    }
}

pub(crate) use crate::index::{IndexFile, index_stamp, read_index_header};

// ---------------------------------------------------------------------------------------------------------------
// Where Git reads its configuration (GitProcess.StandardAttributeFiles, GitLocations, LibGit2Search)

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

impl Git {
    /// The system and global attribute files Git reads, when the in-process route may run: the selected Git's file
    /// locations are known, libgit2 reads the same configuration files, and no environment variable changes what Git
    /// reads. None means "use Git's command line" (C#: `GitProcess.StandardAttributeFiles`).
    pub(crate) fn standard_attribute_files(&self) -> Option<Vec<PathBuf>> {
        if self.is_native() {
            return self.native_attribute_files().ok();
        }
        self.command_attribute_files().ok()
    }

    /// `standard_attribute_files` with the reason when it declines (what `Unsupported` carries in native mode).
    pub(crate) fn standard_attribute_files_reason(&self) -> Result<Vec<PathBuf>, Decline> {
        if self.is_native() {
            return self.native_attribute_files();
        }
        self.command_attribute_files()
    }

    /// Where this Git reads attributes from outside the repository: the system file and `<xdg>/git/attributes` (which
    /// Git reads only when `core.attributesFile` is not set). Declines what `standard_attribute_files_reason` declines,
    /// and a legacy file next to the client that would make a third source.
    pub(crate) fn standard_attribute_locations(&self) -> Result<AttributeLocations, Decline> {
        let files = self.standard_attribute_files_reason()?;
        let locations = if self.is_native() {
            self.config_context().locations()
        } else {
            self.locations().current().or_decline("where this Git reads its configuration is not known yet")?
        };
        let found = AttributeLocations { system: locations.attributes_system, xdg: locations.attributes_global };
        for file in &files {
            let known = found.system.as_deref().is_some_and(|system| same_path(system, file))
                || found.xdg.as_deref().is_some_and(|xdg| same_path(xdg, file));
            if !known && file.is_file() {
                return Err(Decline::new(format!("{} is an attributes file this Git may read", file.display())));
            }
        }
        Ok(found)
    }

    /// `<xdg>/git/ignore`, which Git reads only when `core.excludesFile` is not set.
    pub(crate) fn standard_ignore_file(&self) -> Result<Option<PathBuf>, Decline> {
        let locations = if self.is_native() {
            self.config_context().locations()
        } else {
            self.locations().current().or_decline("where this Git reads its configuration is not known yet")?
        };
        Ok(locations.attributes_global.map(|file| file.with_file_name("ignore")))
    }

    /// Puts libgit2's process-wide search paths in place for the built-in engine before any handle of this process reads
    /// configuration through this instance: the first engine sets them, the same configuration again is fine, and another
    /// configuration is refused by name (the paths are one for the whole process). A command Git has none to set here (its
    /// alignment goes through `align_search_paths`).
    pub(crate) fn activate_search_paths(&self) -> Result<(), Decline> {
        if self.is_native() { self.config_context().activate() } else { Ok(()) }
    }

    /// The built-in engine's: its configuration context names the files, or the variable that blocks the read.
    fn native_attribute_files(&self) -> Result<Vec<PathBuf>, Decline> {
        let context = self.config_context();
        context.activate()?;
        Ok(context.attribute_files().to_vec())
    }

    fn command_attribute_files(&self) -> Result<Vec<PathBuf>, Decline> {
        const CHANGING: [&str; 13] = [
            "GIT_CONFIG",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_SYSTEM",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_ATTR_SYSTEM",
            "GIT_ATTR_GLOBAL",
            "GIT_ATTR_SOURCE",
            "GIT_ATTR_NOSYSTEM",
            "GIT_REPLACE_REF_BASE",
            "GIT_NO_REPLACE_OBJECTS",
            "GIT_SHALLOW_FILE",
            "GIT_GRAFT_FILE",
        ];
        if let Some(key) = CHANGING.iter().find(|key| self.variable_os(key).is_some_and(|value| !value.is_empty())) {
            return Err(Decline::new(format!("{key} is set, and Git and libgit2 may not read it alike")));
        }
        if let Some(decline) = crate::config_context::settings_of_the_environment(&|key| self.variable(key)) {
            return Err(decline);
        }
        if let Some(program_data) = env("ProgramData")
            && Path::new(&program_data).join("Git").join("config").exists()
        {
            return Err(Decline::new("a system configuration file in the program-data folder exists"));
        }
        // Known from `git var -l` (or its cache file, or Git for Windows' layout) on every system; until then the
        // command line answers (C#: `_locations.Current`).
        let locations =
            self.locations().current().or_decline("where this Git reads its configuration is not known yet")?;
        let system =
            locations.attributes_system.clone().or_decline("this Git's system attributes file is not known")?;
        align_search_paths(&locations)?;
        let mut files = vec![system];
        files.extend(locations.attributes_global.clone());
        // Git for Windows before 2.24 kept system files under <mingw>\etc; checking it too only adds caution.
        #[cfg(feature = "command-git")]
        if let Some(client) = self.local_client_path()
            && let Some(mingw) = client.parent().and_then(|bin| bin.parent())
        {
            files.push(full_path(mingw.join("etc").join("gitattributes")));
        }
        Ok(files)
    }

    /// The configuration files every repository's handle and helper depend on (C#: `SharedConfigFiles`).
    pub(crate) fn shared_config_files(&self) -> Vec<PathBuf> {
        match self.locations().current() {
            Some(locations) => {
                let mut files = locations.config_global.clone();
                files.push(locations.config_system.clone().unwrap_or_default());
                files
            }
            None => vec![],
        }
    }
}

/// The attribute files outside the repository (see `Git::standard_attribute_locations`).
pub(crate) struct AttributeLocations {
    pub system: Option<PathBuf>,
    pub xdg: Option<PathBuf>,
}

/// Keeps libgit2's process-wide configuration search paths equal to the selected Git's (C#: `LibGit2Search.TryAlign`):
/// the system file is named `gitconfig` and the global files are exactly `<home>/.gitconfig` and
/// `<xdg>/git/config`. A second Git that needs other folders is refused: the first one stays.
pub(crate) fn align_search_paths(locations: &crate::locations::GitLocations) -> Result<(), Decline> {
    const DIFFER: &str = "this Git's configuration folders differ from what libgit2 searches";
    let name = |path: &Path| path.file_name().map(|name| name.to_string_lossy().into_owned());
    let Some(system) = locations.config_system.as_deref().filter(|path| name(path).as_deref() == Some("gitconfig"))
    else {
        return Err(Decline::new(DIFFER));
    };
    let home = locations.config_global.iter().find(|path| name(path).as_deref() == Some(".gitconfig"));
    let xdg = locations.config_global.iter().find(|path| {
        name(path).as_deref() == Some("config")
            && path.parent().and_then(|parent| parent.file_name()).is_some_and(|folder| folder == "git")
    });
    let (Some(home), Some(xdg)) = (home, xdg) else { return Err(Decline::new(DIFFER)) };
    if locations.config_global.len() != 2 {
        return Err(Decline::new(DIFFER));
    }
    let (Some(system), Some(home), Some(xdg)) = (system.parent(), home.parent(), xdg.parent()) else {
        return Err(Decline::new(DIFFER));
    };
    // (the reason says which: the folders are not Git's, or another configuration already owns libgit2 in this process)
    crate::config_context::set_search_paths(
        crate::config_context::SearchPaths {
            system: Some(system.to_path_buf()),
            global: Some(home.to_path_buf()),
            xdg: Some(xdg.to_path_buf()),
            programdata: None,
        },
        crate::config_context::Owner::Command,
    )
}

// ---------------------------------------------------------------------------------------------------------------
// NativeRepositoryPool.cs

const MAX_IDLE_PER_DIRECTORY: usize = 2;
/// The watcher closes the handles of the checkout on screen as soon as Git touches its packs (`release_objects`).
/// Without one (a network drive, a checkout that is not shown) an old pack is held for up to this long after the last
/// read. Git for Windows deletes a pack it has replaced with a plain `unlink`, which fails while the file is mapped.
/// It is said (not checked in a test) to try again for about 70 ms, then to ask "Should I try again?" in a terminal and
/// otherwise to leave the old pack where it is. Nothing is lost by that; the next `git gc` deletes it. With 5 s instead,
/// a refresh after a longer pause would open the handle again: 0.8 ms more with 50 files, 12 with 5,000 and 117 with
/// 50,000 (`a_refresh_after_the_handles_were_closed`).
const IDLE_LIFETIME: Duration = Duration::from_secs(30);

struct Handle {
    repository: Repository,
    stamp: String,
    last_use: Instant,
    /// The folders its objects come from: the repository's own, and the ones it borrows from.
    objects: Vec<PathBuf>,
}

/// The object folder of the repository with this common folder and those its alternates name, and theirs.
pub(crate) fn object_folders(common: &Path) -> Vec<PathBuf> {
    let real = |folder: PathBuf| std::fs::canonicalize(&folder).unwrap_or(folder);
    let mut folders = vec![real(common.join("objects"))];
    let mut next = 0;
    while let Some(folder) = folders.get(next).filter(|_| next < 32) {
        let named = std::fs::read(folder.join("info").join("alternates")).unwrap_or_default();
        let named: Vec<PathBuf> = named
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty() && !line.starts_with(b"#"))
            .filter_map(crate::paths::from_bytes)
            .map(|other| real(folder.join(other)))
            .collect();
        for other in named {
            if !folders.contains(&other) {
                folders.push(other);
            }
        }
        next += 1;
    }
    folders
}

/// The idle handles. One that nobody uses for `lifetime` is closed without any call: it keeps the packs mapped, and on Windows
/// Git cannot delete a file that is. (C#: the `_sweeper` of `NativeRepositoryPool`.)
struct Pool {
    kept: Arc<Kept>,
    lifetime: Duration,
}

#[derive(Default)]
struct Kept {
    state: Mutex<Idle>,
    ended: Condvar,
}

#[derive(Default)]
struct Idle {
    handles: HashMap<String, Vec<Handle>>,
    /// A thread waits for the next handle to grow too old. There is none while no handle is idle.
    sweeping: bool,
    /// When the handles on an object folder were last released: one that was in use then is closed when it is given back.
    released: HashMap<PathBuf, Instant>,
    /// The engine is gone: the thread ends.
    ended: bool,
}

impl Pool {
    fn new(lifetime: Duration) -> Pool {
        Pool { kept: Arc::default(), lifetime }
    }

    fn release(&self) {
        let handles = std::mem::take(&mut self.kept.state.lock().unwrap().handles);
        drop(handles); // (without the lock: closing takes a while)
    }

    /// Closes the idle handles that read objects from this folder.
    fn release_objects(&self, objects: &Path) {
        let objects = std::fs::canonicalize(objects).unwrap_or_else(|_| objects.to_path_buf());
        let mut idle = self.kept.state.lock().unwrap();
        let mut closed = Vec::new();
        for handles in idle.handles.values_mut() {
            closed.extend(handles.extract_if(.., |handle| handle.objects.contains(&objects)));
        }
        if idle.released.len() >= 256 && !idle.released.contains_key(&objects) {
            // (the oldest one: no read takes as long as 256 repositories take to be packed)
            let oldest = idle.released.iter().min_by_key(|one| one.1).map(|one| one.0.clone());
            oldest.map(|oldest| idle.released.remove(&oldest));
        }
        idle.released.insert(objects, Instant::now());
        drop(idle);
        drop(closed);
    }

    /// Takes back a handle that was in use since `taken`.
    fn put(&self, key: String, handle: Handle, taken: Instant) {
        let mut idle = self.kept.state.lock().unwrap();
        if handle.objects.iter().any(|folder| idle.released.get(folder).is_some_and(|released| *released >= taken)) {
            drop(idle);
            return;
        }
        let handles = idle.handles.entry(key).or_default();
        if handles.len() >= MAX_IDLE_PER_DIRECTORY {
            drop(idle);
            return;
        }
        handles.push(handle);
        if !idle.sweeping {
            let (kept, lifetime) = (self.kept.clone(), self.lifetime);
            let started = std::thread::Builder::new().name("idle handles".into()).spawn(move || kept.sweep(lifetime));
            // (no thread to be had: the next `open` looks for old handles too)
            idle.sweeping = started.is_ok();
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let mut idle = self.kept.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        idle.ended = true;
        let handles = std::mem::take(&mut idle.handles);
        drop(idle);
        self.kept.ended.notify_all();
        drop(handles);
    }
}

impl Kept {
    /// Closes each handle that has been idle for `lifetime`, until none is left.
    fn sweep(&self, lifetime: Duration) {
        let mut idle = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        while !idle.ended {
            let old = idle.take_older_than(lifetime);
            if !old.is_empty() {
                drop(idle);
                drop(old);
                idle = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                continue;
            }
            let Some(oldest) = idle.handles.values().flatten().map(|handle| handle.last_use).min() else { break };
            let wait = lifetime.saturating_sub(oldest.elapsed());
            idle = self.ended.wait_timeout(idle, wait).unwrap_or_else(|poisoned| poisoned.into_inner()).0;
        }
        idle.sweeping = false;
    }
}

impl Idle {
    fn take_older_than(&mut self, lifetime: Duration) -> Vec<Handle> {
        let mut old = Vec::new();
        self.handles.retain(|_, handles| {
            old.extend(handles.extract_if(.., |handle| handle.last_use.elapsed() >= lifetime));
            !handles.is_empty()
        });
        old
    }
}

pub(crate) struct Lease<'a> {
    pool: &'a Pool,
    key: String,
    handle: Option<Handle>,
    taken: Instant,
}

impl Lease<'_> {
    pub fn repository(&self) -> &Repository {
        &self.handle.as_ref().unwrap().repository
    }

    /// Gives the handle up instead of pooling it: its object cache and its pack mappings are freed now. For the reads that walk a
    /// whole history (the count, a range against the remotes), which leave hundreds of megabytes in them.
    pub fn discard(mut self) {
        self.handle = None;
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if let Some(mut handle) = self.handle.take() {
            handle.last_use = Instant::now();
            self.pool.put(self.key.clone(), handle, self.taken);
        }
    }
}

/// Sizes and write times of everything libgit2 reads once per handle.
fn pool_stamp(git: &Git, location: &RepositoryLocation) -> String {
    let mut files = vec![
        location.common_directory.join("config"),
        location.git_directory.join("config.worktree"),
        location.common_directory.join("objects").join("info").join("alternates"),
        location.common_directory.join("info").join("grafts"),
        location.common_directory.join("shallow"),
        location.common_directory.join("commondir"),
        location.git_directory.join("commondir"),
        location.common_directory.join("objects").join("pack"),
    ];
    // `includeIf "onbranch:"` is decided by HEAD when the configuration is loaded.
    files.extend(crate::ref_store::files::head_stamp_files(&location.git_directory));
    files.extend(git.shared_config_files());
    // The files the configuration files include (and theirs, a few levels down): libgit2 reads them once per handle.
    let mut index = 0;
    // id-lint: a count of files
    while index < files.len() && files.len() < 64 {
        let found = crate::stamp::includes(&files[index]);
        for file in found {
            if !files.contains(&file) {
                files.push(file);
            }
        }
        index += 1;
    }
    files.iter().map(|f| file_stamp(f)).collect::<Vec<_>>().join("|")
}

pub(crate) use crate::stamp::file_stamp_of as file_stamp;

impl Native {
    /// Leases a handle for `directory` (a checkout or a Git directory). A handle is reused while the files whose
    /// contents libgit2 caches for the life of a handle are unchanged; idle handles older than 30 s are closed (`Pool`).
    pub(crate) fn open<'a>(&'a self, git: &Git, directory: &Path, location: &RepositoryLocation) -> Option<Lease<'a>> {
        git.activate_search_paths().ok()?;
        let key = full_path(directory).to_string_lossy().trim_end_matches(['\\', '/']).to_string();
        let stamp = pool_stamp(git, location);
        {
            let mut idle = self.pool.kept.state.lock().unwrap();
            drop(idle.take_older_than(self.pool.lifetime));
            if let Some(handles) = idle.handles.get_mut(&key) {
                if let Some(position) = handles.iter().rposition(|h| h.stamp == stamp) {
                    let handle = handles.remove(position);
                    handles.retain(|h| h.stamp == stamp);
                    return Some(Lease { pool: &self.pool, key, handle: Some(handle), taken: Instant::now() });
                }
                handles.clear();
            }
        }
        self.opened.fetch_add(1, Ordering::Relaxed);
        let taken = Instant::now();
        let repository = Repository::open(&key).ok()?;
        // A handle on a linked worktree must see the repository's own configuration; otherwise config-dependent
        // reads cannot be trusted (C#: libgit2 0.32 did not load it).
        if !same_path(&location.common_directory, &location.git_directory)
            && repository.config().ok()?.open_level(git2::ConfigLevel::Local).is_err()
        {
            return None;
        }
        let objects = object_folders(repository.commondir());
        let handle = Handle { repository, stamp, last_use: Instant::now(), objects };
        Some(Lease { pool: &self.pool, key, handle: Some(handle), taken })
    }
}

pub(crate) fn same_path(left: &Path, right: &Path) -> bool {
    let normalise = |p: &Path| {
        let text = full_path(p).to_string_lossy().trim_end_matches(['\\', '/']).to_string();
        if cfg!(windows) || cfg!(target_os = "macos") { text.to_lowercase() } else { text }
    };
    if normalise(left) == normalise(right) {
        return true;
    }
    // libgit2 reports long names where the caller may have used a short (8.3) one: compare what both resolve to.
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => normalise(&a) == normalise(&b),
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Attributes (GitRepository.Preview.cs HasSimpleAttributes)

// ---------------------------------------------------------------------------------------------------------------
// Status (GitRepository.WorkspaceStatus.cs)

pub(crate) fn config_has(config: &git2::Config, key: &str) -> bool {
    config.get_entry(key).is_ok()
}

/// `extensions.worktreeConfig`, `core.bare` and `core.worktree` are read by Git's setup from the repository's own
/// `config` file alone, without following `[include]`; libgit2's local level follows it. A value one of them has
/// through an include is a setting Git does not see (it would give the wrong commit author through `config.worktree`, a
/// linked worktree "that must be run in a work tree", a checkout read as bare), so it declines by name.
fn setup_setting_through_include(config: &git2::Config) -> Option<Decline> {
    let mut entries = config.entries(None).ok()?;
    while let Some(entry) = entries.next() {
        let Ok(entry) = entry else {
            return Some(Decline::new(
                "a repository setting cannot be read where Git reads it, which is not supported yet",
            ));
        };
        let named = matches!(entry.name_bytes(), b"extensions.worktreeconfig" | b"core.bare" | b"core.worktree");
        if named && entry.level() == git2::ConfigLevel::Local && entry.include_depth() > 0 {
            return Some(Decline::new(
                "extensions.worktreeConfig, core.bare or core.worktree is set through an [include] in the repository's \
                 configuration, which Git does not read for them and libgit2 does, so the repository's setup is not \
                 read yet",
            ));
        }
    }
    None
}

/// The first `includeIf` with a condition that is not followed here although a Git follows it: `hostname:` (Git 2.98.0;
/// 2.56.1 ignores it) and `worktree:~name/` (another person's home folder), or one whose pattern libgit2 gave up matching
/// (many stars beside a long text; Git goes on without an end). What it includes may name the author or the
/// signing key, so no write is made ([`crate::write_guard`]); the repository still opens and reads. The reason names the
/// file and the condition. A word no Git knows is passed over by Git too, and here.
/// (`config_context.rs`, `include_if_hostname_stops_writes_and_leaves_reading`.)
pub(crate) fn unfollowed_condition(config: &git2::Config) -> Option<String> {
    let cannot_read = || Some("a configuration file cannot be read".to_string());
    let of_another = |condition: &str| {
        let home = condition.strip_prefix("worktree:~").or_else(|| condition.strip_prefix("worktree/i:~"));
        condition.starts_with("hostname:") || home.is_some_and(|name| !name.is_empty() && !name.starts_with('/'))
    };
    let mut entries = config.entries(None).ok()?;
    while let Some(entry) = entries.next() {
        let Ok(entry) = entry else { return cannot_read() };
        let Some(rest) = entry.name_bytes().strip_prefix(b"includeif.") else { continue };
        let rest = String::from_utf8_lossy(rest);
        // Only `path` includes anything.
        let (condition, what) = match rest.strip_suffix(".sgdundecided") {
            // An address pattern may hold a password: its words only.
            Some(condition) if condition.starts_with("hasconfig:") => ("hasconfig:remote.*.url:…", "could not decide"),
            Some(condition) => (condition, "could not decide"),
            None => match rest.strip_suffix(".path") {
                Some(condition) if of_another(condition) => (condition, "does not follow yet"),
                _ => continue,
            },
        };
        let file = crate::config_value::file_of(entry).unwrap_or_default();
        return Some(format!(
            "the configuration file \"{file}\" has includeIf \"{condition}\", a condition that Simple Git Desktop {what}"
        ));
    }
    None
}

/// Why a configuration cannot be trusted for any reading: a setting of the repository's setup that comes through an
/// include. (The conditions of `includeIf` are libgit2's; those that are not followed stop writes only:
/// [`unfollowed_condition`].)
pub(crate) fn unreadable_include(config: &git2::Config) -> Option<Decline> {
    setup_setting_through_include(config)
}

pub(crate) fn config_bool(config: &git2::Config, key: &str) -> Option<bool> {
    config.get_bool(key).ok()
}

/// What the attributes say about the bytes Git compares for one tracked file in the working folder.
#[derive(Debug, PartialEq, Eq)]
enum Conversion {
    /// Nothing Git applies that libgit2 does not (`text`, `eol` and `crlf` are libgit2's too).
    None,
    /// `filter=lfs`, installed or not, with no extension: the file is compared with its pointer.
    Lfs,
    /// A filter, `ident` or `working-tree-encoding` only Git applies: the file is not read, the reason says why.
    Other(String),
}

/// How a tracked file is converted on its way to the index, for a file Git reads again.
enum Class {
    /// `filter=lfs`: compared with its pointer.
    Lfs,
    /// Line ends and `ident`, by the shared converter.
    Plain(crate::native_patch::convert::Plan),
}

/// What Git says of a tracked file whose stat data no longer fits its index entry.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Modified,
    Clean,
    /// Git's answer is not reproduced: the file is named, with the reason.
    Unread(String),
}

/// What decides how the working files of a checkout are converted before Git compares them with the index.
///
/// The attributes are read by lane B's matcher as Git reads them (`native_patterns`: quoted patterns, a line
/// starting with `!`
/// or ending in a `# note`, macros, the order of the files): one `Attributes` per status read keeps the parsed files
/// for the next path.
struct ConversionRules<'a> {
    config: &'a git2::Config,
    /// Why the attributes cannot be read at all (`attr.tree`): said of each file whose content has to be compared.
    attributes: Result<crate::native_patch::attributes::Attributes, String>,
    index: ParsedIndex<'a>,
    /// Digests of LFS files, and whether the scan was superseded.
    lfs: &'a crate::native_lfs::LfsCache,
    stop: &'a dyn Fn() -> bool,
    /// The files that need not be read again, and when this scan began (before it looked at any file).
    notes: &'a crate::native_notes::Notes,
    begun: std::time::SystemTime,
}

/// The `.gitattributes` files the index holds, read from the index this scan already parsed (not from disk again).
pub(crate) struct ParsedIndex<'a> {
    pub(crate) repo: &'a Repository,
    pub(crate) index: Option<&'a IndexFile>,
}

impl crate::native_patch::attributes::IndexBlobs for ParsedIndex<'_> {
    fn attribute_blob(&self, path: &str) -> Result<crate::native_patch::attributes::IndexBlob, Decline> {
        use crate::native_patch::attributes::IndexBlob;
        let Some(index) = self.index else { return Ok(IndexBlob::Absent) };
        let target = path.as_bytes();
        let first = index.entries.partition_point(|entry| entry.path.as_bytes() < target);
        let mut found = None;
        for entry in index.entries[first..].iter().take_while(|entry| entry.path == path) {
            if entry.stage == 0 || (entry.stage == 2 && found.is_none()) {
                found = Some(entry);
            }
        }
        let Some(entry) = found else { return Ok(IndexBlob::Absent) };
        if !entry.is_regular_file() {
            return Ok(IndexBlob::Other);
        }
        let id = index.oid(entry).or_decline("an index entry has no object id")?;
        let small = self
            .repo
            .odb()
            .and_then(|odb| odb.read_header(id))
            .is_ok_and(|(size, kind)| kind == git2::ObjectType::Blob && (size as u64) <= SMALL_WORKING_FILE_LIMIT);
        if !small {
            return Err(Decline::new(format!("the index's {path} could not be read or is large")));
        }
        let blob = self.repo.find_blob(id).or_decline("the index's attribute file could not be read")?;
        Ok(IndexBlob::Regular(blob.content().to_vec()))
    }
}

/// The attribute files Git reads for the comparison of two commits of `location`.
fn working_attributes(
    git: &Git,
    location: &RepositoryLocation,
    config: &git2::Config,
) -> Result<crate::native_patch::attributes::Attributes, Decline> {
    use crate::native_patch::attributes::{Attributes, IndexFallback, ReadOrder, Sources};
    let places = git.standard_attribute_locations()?;
    let info = Some(location.common_directory.join("info").join("attributes"));
    // (without a working folder no `.gitattributes` counts, the one in the repository's own folder neither)
    let order = if location.worktree_path.is_some() { ReadOrder::default() } else { ReadOrder::Nowhere };
    let top = location.worktree_path.clone().unwrap_or_else(|| location.git_directory.clone());
    let sources = Sources::new(config, places.system, places.xdg, info, top, IndexFallback::Use)?;
    Ok(Attributes::new(sources.with_order(order)))
}

impl<'a> ConversionRules<'a> {
    fn new(
        repo: &'a Repository,
        config: &'a git2::Config,
        locations: Result<AttributeLocations, Decline>,
        index: Option<&'a IndexFile>,
        lfs: &'a crate::native_lfs::LfsCache,
        notes: &'a crate::native_notes::Notes,
        stop: &'a dyn Fn() -> bool,
    ) -> ConversionRules<'a> {
        use crate::native_patch::attributes::{Attributes, IndexFallback, Sources};
        let attributes = locations.map_err(|decline| decline.to_string()).and_then(|locations| {
            let worktree = repo.workdir().map(Path::to_path_buf).ok_or("the repository has no working folder")?;
            let info = Some(repo.commondir().join("info").join("attributes"));
            Sources::new(config, locations.system, locations.xdg, info, worktree, IndexFallback::Use)
                .map(Attributes::new)
                .map_err(|decline| decline.to_string())
        });
        ConversionRules {
            config,
            attributes,
            index: ParsedIndex { repo, index },
            lfs,
            stop,
            notes,
            begun: std::time::SystemTime::now(),
        }
    }

    /// What a `filter` attribute means: None when Git runs nothing for it on the way in, else what the driver makes of the
    /// file.
    fn driver(&self, driver: &str) -> Option<Conversion> {
        if driver == crate::lfs::settings::FILTER {
            return Some(match crate::lfs::settings::foreign(self.config) {
                None => Conversion::Lfs,
                Some(reason) => Conversion::Other(reason),
            });
        }
        if !crate::filter_commands::counts_on_the_way_in(self.config, driver) {
            return None;
        }
        Some(Conversion::Other(format!("the filter \"{driver}\" converts it, which only Git applies")))
    }

    /// What Git does to the working file of a tracked `path` on its way to the index (for a file whose stat data no
    /// longer fits its entry): the settled conversion, or why it cannot be told. Git's own attribute reading, the
    /// shared converter's plan.
    fn classify(
        &self,
        converter: &Result<crate::native_patch::convert::Converter, String>,
        path: &str,
    ) -> Result<Class, String> {
        use crate::native_patch::attributes::Setting;
        let attributes = self.attributes.as_ref().map_err(|reason| reason.clone())?;
        let mut resolved = attributes.resolve(path, &self.index).map_err(|decline| decline.to_string())?;
        if let Setting::Value(driver) = resolved.get("filter") {
            match self.driver(&driver) {
                Some(Conversion::Lfs) => return Ok(Class::Lfs),
                Some(Conversion::Other(reason)) => return Err(reason),
                _ => resolved = resolved.without("filter"),
            }
        }
        if let Some(encoding) = crate::native_patch::convert::encoding_outside(&resolved) {
            return Err(encoded(&encoding).to_string());
        }
        let converter = converter.as_ref().map_err(|reason| reason.clone())?;
        converter
            .plan(&resolved)
            .map(Class::Plain)
            .map_err(|other| format!("its {} attribute is not applied", other.attribute))
    }

    /// The conversion of `path` (relative to the checkout, with `/`), or why it cannot be told.
    fn of(&self, path: &str) -> Result<Conversion, String> {
        use crate::native_patch::attributes::Setting;
        let attributes = self.attributes.as_ref().map_err(|reason| reason.clone())?;
        let resolved = attributes.resolve(path, &self.index).map_err(|decline| decline.to_string())?;
        if let Setting::Value(driver) = resolved.get("filter")
            && let Some(conversion) = self.driver(&driver)
        {
            return Ok(conversion);
        }
        if resolved.get("ident") == Setting::Set {
            return Ok(Conversion::Other("its ident attribute rewrites it, which only Git applies".to_string()));
        }
        if let Some(encoding) = crate::native_patch::convert::encoding_outside(&resolved) {
            return Ok(Conversion::Other(encoded(&encoding).to_string()));
        }
        Ok(Conversion::None)
    }
}

/// Why a file with this `working-tree-encoding` is not read; an empty one stands for the attribute without a value.
fn encoded(encoding: &str) -> &'static str {
    if encoding.is_empty() {
        "its working-tree-encoding names no encoding, which stops Git too"
    } else {
        "its working-tree-encoding converts it, which only Git applies"
    }
}

/// The workspace status read in-process (C#: `TryReadWorkspaceStatus`), or the reason it declines where Git could
/// answer differently: the command route ignores the reason, the built-in engine (which has no command route)
/// reports it as `Unsupported`.
///
/// What it answers equals `git status --porcelain=v2 --branch --untracked-files=all` (the oracle tests of
/// `native_status_wave2.rs` and `status_equivalence.rs`): staged renames, unmerged entries and an operation in
/// progress, type changes, submodules (with what changed inside), untracked nested repositories, index versions 2 to 4,
/// any number of entries, `core.excludesFile` and `core.attributesFile`. It declines what only Git's own code
/// answers: a filter, `ident` or `working-tree-encoding` attribute, a split or sparse index, assume-unchanged,
/// skip-worktree and intent-to-add entries, and the like, each with its reason.
pub(crate) fn read_status(git: &Git, location: &RepositoryLocation) -> Result<RepositoryStatus, Decline> {
    read_status_with(git, location, Rows::Workspace, &|| false)
}

/// The status, read again only where `journal` says the working folder changed since the status kept for this checkout
/// (`native_incremental`), else in full; the answer is kept for the next journal. The second value says whether only
/// the journal's paths were read.
pub(crate) fn read_status_since(
    git: &Git,
    location: &RepositoryLocation,
    journal: &crate::native_incremental::WatchJournal,
    stop: &dyn Fn() -> bool,
) -> Result<(RepositoryStatus, bool), Decline> {
    let cache = &git.engine().statuses;
    let kept = cache.get(&location.git_directory).filter(|kept| kept.position == journal.since);
    let previous = match (&kept, &journal.paths) {
        (Some(kept), Some(paths)) => Some((kept, paths.as_slice())),
        _ => None,
    };
    match read_status_from(git, location, Rows::Workspace, Trees::Remembered, stop, previous, true) {
        Ok(read) => {
            if let Some(mut kept) = read.kept {
                kept.position = journal.now;
                cache.put(kept);
            }
            Ok((read.status, read.incremental))
        }
        Err(decline) => {
            cache.forget(&location.git_directory);
            Err(decline)
        }
    }
}

/// Whether the workspace status may leave the submodules' content out, as the command route does for the same
/// checkout and configuration (`Git::can_leave_submodule_content`): no configuration sets a submodule ignore rule
/// (`submodule.<name>.ignore`, `diff.ignoreSubmodules`, an `ignore` line of `.gitmodules` or of the worktree's own
/// configuration) and no environment variable adds configuration. A `.gitmodules` that is not on the disk, as when it is outside
/// a sparse checkout, counts as the index has it, else as HEAD has it. With a rule, Git's own answer is the whole status
/// (its rule is applied there), so this one reports the whole status too (with its note). A command Git asks its own
/// locations (the same answer for both routes); the built-in engine reads the configuration through libgit2.
fn can_leave_submodule_content(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    config: &git2::Config,
    index: Option<&IndexFile>,
) -> bool {
    if !git.is_native() {
        return git.can_leave_submodule_content(location);
    }
    let Some(worktree) = &location.worktree_path else { return true };
    let set = |key: &str| git.variable_os(key).is_some_and(|value| !value.is_empty());
    if set("GIT_CONFIG_PARAMETERS") || set("GIT_CONFIG_COUNT") || set("GIT_CONFIG") {
        return false;
    }
    !config_sets_submodule_ignore(config)
        && !crate::submodules::sets_submodule_ignore(&worktree.join(".gitmodules"))
        && !index.is_some_and(|index| recorded_ignore(repo, index, &worktree.join(".gitmodules")))
        && !crate::submodules::sets_submodule_ignore(&location.git_directory.join("config.worktree"))
}

/// Whether a `.gitmodules` that is not on the disk sets a rule where the repository has it. Asked with each status, so only as much
/// is read as is needed: mostly there is no submodule.
fn recorded_ignore(repo: &Repository, index: &IndexFile, file: &Path) -> bool {
    const NAME: &str = ".gitmodules";
    if !matches!(file.symlink_metadata(), Err(error) if crate::not_there::is_absent(&error)) {
        return false;
    }
    let sets = |id: git2::Oid| {
        // (one that cannot be read: the whole status is the careful answer)
        repo.find_blob(id)
            .map_or(true, |blob| crate::submodules::ignore_setting(&String::from_utf8_lossy(blob.content())))
    };
    let first = index.entries.partition_point(|entry| entry.path.as_bytes() < NAME.as_bytes());
    if let Some(entry) = index.entries.get(first).filter(|entry| entry.path == NAME) {
        // (in conflict: Git reads none)
        return entry.stage == 0 && index.oid(entry).map_or(true, sets);
    }
    if !index.entries.iter().any(|entry| entry.mode == 0o160000) {
        return false;
    }
    let head = repo.head().and_then(|head| head.peel_to_tree());
    head.is_ok_and(|tree| tree.get_name(NAME).is_some_and(|entry| sets(entry.id())))
}

fn config_sets_submodule_ignore(config: &git2::Config) -> bool {
    config_has(config, "diff.ignoresubmodules")
        // (what can't be read may be one)
        || !matches!(
            config_value::first(config, |entry| config_value::is_submodule_ignore(entry.name_bytes()).then_some(())),
            Ok(None)
        )
}

/// `read_status` that ends early, with `scan_gate::SUPERSEDED` as its reason, once `stop` is true (a newer request for
/// the same checkout exists).
pub(crate) fn read_status_stoppable(
    git: &Git,
    location: &RepositoryLocation,
    stop: &dyn Fn() -> bool,
) -> Result<RepositoryStatus, Decline> {
    read_status_with(git, location, Rows::Workspace, stop)
}

/// The same for what is shown and decides about nothing: it believes the trees that the index remembers, as `git status` does.
pub(crate) fn read_shown_status(
    git: &Git,
    location: &RepositoryLocation,
    stop: &dyn Fn() -> bool,
) -> Result<RepositoryStatus, Decline> {
    read_status_from(git, location, Rows::Workspace, Trees::Remembered, stop, None, false).map(|read| read.status)
}

/// The whole status, every untracked file on its own, what changed inside submodules included, and no renames. Files that
/// Git was told not to look at (assume-unchanged, skip-worktree) are looked at here, unlike in `git status`: this one is
/// asked for what goes with a folder. So every tracked file is read, too, whatever its times say: an edit made in the same
/// step of the clock as the record of the file has the same ones (`an_edit_that_no_time_tells_is_counted_and_kept`).
pub(crate) fn whole_status(git: &Git, location: &RepositoryLocation) -> Result<RepositoryStatus, Decline> {
    read_status_with(git, location, Rows::Read, &|| false)
}

/// [`whole_status`] of a checkout whose folder was moved away from the place that its repository names. `location` has the
/// folder as it is now. The submodules in it have no rows: their `.git` files lead nowhere from there.
pub(crate) fn whole_status_set_aside(git: &Git, location: &RepositoryLocation) -> Result<RepositoryStatus, Decline> {
    read_status_with(git, location, Rows::ReadSetAside, &|| false)
}

/// The repository `git_directory` by itself, wherever its settings say that its working folder is, and also when nothing
/// is there.
pub(crate) fn open_without_folder(git_directory: &Path) -> Result<Repository, git2::Error> {
    let flags = git2::RepositoryOpenFlags::NO_SEARCH | git2::RepositoryOpenFlags::BARE;
    Repository::open_ext(git_directory, flags, std::iter::empty::<&std::ffi::OsStr>())
}

/// Whether a tracked file of the checkout changed: the rows of [`whole_status`] for tracked files, or only the first of
/// them when it is certain. What is not tracked is not looked at, however much it is.
pub(crate) fn tracked_status(git: &Git, location: &RepositoryLocation) -> Result<RepositoryStatus, Decline> {
    read_status_with(git, location, Rows::Tracked, &|| false)
}

/// Which rows a status lists.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rows {
    /// What the app shows of a checkout: renames paired, the content of submodules left out where Git's settings allow.
    Workspace,
    /// Everything in a submodule, without renames (`--no-renames`).
    Whole,
    /// As `Whole`, and no file is taken for unchanged before it was read.
    Read,
    /// As `Read`, for a folder that is not where its repository says, and without its submodules.
    ReadSetAside,
    /// As `Whole`, without untracked files; one row is enough ([`tracked_status`]).
    Tracked,
}

/// A checkpoint of a scan: stops it when a newer request exists.
fn checkpoint(stop: &dyn Fn() -> bool) -> Result<(), Decline> {
    if stop() { Err(Decline::new(crate::scan_gate::SUPERSEDED)) } else { Ok(()) }
}

/// `read_status`, for the `rows` asked for.
fn read_status_with(
    git: &Git,
    location: &RepositoryLocation,
    rows: Rows,
    stop: &dyn Fn() -> bool,
) -> Result<RepositoryStatus, Decline> {
    read_status_from(git, location, rows, Trees::Read, stop, None, false).map(|read| read.status)
}

/// What `read_status_from` read.
struct StatusRead {
    status: RepositoryStatus,
    /// What the next incremental status starts from (when asked to keep it).
    kept: Option<crate::native_incremental::Kept>,
    /// Only the journal's paths were read; the other rows are the kept status's.
    incremental: bool,
}

/// What a scan learns besides the rows, for the kept status.
#[derive(Default)]
struct ScanFacts {
    /// The walk read through a link that stands where a tracked folder was, or the disk has a file under another spelling.
    through_links: bool,
    /// Staged additions and deletions: a rename pairs them across the checkout, so they are always read again.
    always: Vec<String>,
    /// Every path whose index entry differs from HEAD (`Scope::exact`).
    staged: Vec<String>,
}

/// `read_status_with`; with `previous` (the kept status and the paths changed since), reads only those paths when the
/// inputs are the kept ones (`native_incremental`); with `keep`, returns what the next incremental status needs.
fn read_status_from(
    git: &Git,
    location: &RepositoryLocation,
    rows: Rows,
    trees: Trees,
    stop: &dyn Fn() -> bool,
    previous: Option<(&crate::native_incremental::Kept, &[String])>,
    keep: bool,
) -> Result<StatusRead, Decline> {
    use crate::native_incremental as incremental;
    use crate::native_stale::Looked;
    checkpoint(stop)?;
    git.standard_attribute_files_reason()?;
    let git_directory = &location.git_directory;
    let before = in_progress(git_directory).map_err(|error| Decline::new(error.to_string()))?;
    let directory = location.worktree_path.as_ref().or_decline("the repository has no working folder")?;
    let index_path = git_directory.join("index");
    let unborn_ok = git.is_native();
    // An unborn branch has no index until the first `git add`: that is an empty one.
    let index_missing = unborn_ok && !index_path.exists();
    let begun = std::time::SystemTime::now();
    let stamp =
        if index_missing { None } else { Some(index_stamp(&index_path).or_decline("the index cannot be read")?) };
    let lock = PathBuf::from(format!("{}.lock", index_path.display()));
    // Git's own status reads the index whatever holds `index.lock` (it takes the lock only to refresh the file, and
    // goes on without it), so the built-in engine reads on too: a lock another program holds, or one a crashed program
    // left, must not keep a checkout from opening. The command route keeps its answer from Git.
    if !git.is_native() && lock.exists() {
        return Err(Decline::transient("the index is locked by another Git command"));
    }
    let index = if index_missing {
        None
    } else {
        let ids = git.format_at(git_directory).or_decline("the format of the object ids cannot be read")?;
        let index = stamp.and_then(|stamp| git.engine().indexes.read_at(&index_path, ids, stamp));
        if index.is_none() && index_stamp(&index_path) != stamp {
            return Err(Decline::transient("the index changed while it was read"));
        }
        let index = index.ok_or_else(|| {
            Decline::new(crate::native_write::why_unreadable(&index_path, ids).unwrap_or("the index cannot be read"))
        })?;
        if let Some(why) = crate::native_write::kind_not_read(&index) {
            return Err(Decline::new(why));
        }
        Some(index)
    };
    let (lease, moved);
    let repo = if rows == Rows::ReadSetAside {
        git.activate_search_paths()?;
        moved = open_without_folder(git_directory)
            .and_then(|mut repo| repo.set_workdir(directory, false).map(|()| repo))
            .or_decline("the repository cannot be opened")?;
        &moved
    } else {
        lease = git.engine().open(git, directory, location).or_decline("the repository cannot be opened")?;
        lease.repository()
    };
    if repo.is_bare()
        || repo.workdir().is_none_or(|w| !same_path(w, directory))
        || !same_path(repo.path(), git_directory)
    {
        return Err(Decline::new("the repository is bare or opened somewhere else than it was found"));
    }
    let config = crate::config_value::as_they_are(repo).or_decline("the configuration cannot be read")?;
    if let Some(decline) = unreadable_include(&config) {
        return Err(decline);
    }
    // Git applies replace refs and grafts to every commit it reads (the ahead and behind counts, the tree it compares
    // the index with); libgit2 applies neither, so every row could be wrong.
    let replaced = "the repository has replace refs or grafts, which libgit2 does not apply as Git does";
    if location.common_directory.join("info").join("grafts").exists() {
        return Err(Decline::new(replaced));
    }
    if let Some(why) = crate::ref_store::why_replaced(repo, replaced) {
        return Err(Decline::new(why));
    }
    status_settings_supported(&config)?;
    let mut exceptions = IndexExceptions::default();
    // Which files are untracked and which are ignored is decided here, by Git's rules (`native_ignore`), not by libgit2's.
    let ignore =
        crate::native_ignore::Ignore::new(&config, git.standard_ignore_file()?, &location.common_directory, directory)?
            .with_left_out(repo, index.as_deref());
    let rules = ConversionRules::new(
        repo,
        &config,
        git.standard_attribute_locations(),
        index.as_deref(),
        &git.engine().lfs,
        &git.engine().notes,
        stop,
    );
    match &index {
        Some(index) => {
            let sparse = config_bool(&config, "core.sparsecheckout") == Some(true)
                && config_bool(&config, "sparse.expectfilesoutsideofpatterns") != Some(true);
            exceptions = index_exceptions(
                index,
                config_bool(&config, "core.ignorecase").unwrap_or(false),
                sparse.then_some(directory.as_path()),
                // (the whole status compares the files that are there beside a sparse checkout itself, below)
                !matches!(rows, Rows::Whole | Rows::Read | Rows::ReadSetAside),
            );
        }
        None => {
            // No index file is an empty index only while HEAD is unborn, whatever its branch is called (a repository
            // is "empty" for libgit2 only when HEAD names `init.defaultBranch`).
            let unborn = matches!(repo.head(), Err(error) if error.code() == git2::ErrorCode::UnbornBranch);
            if !unborn {
                return Err(Decline::new("the repository has commits but no index"));
            }
        }
    }
    let BranchState { tip, branch, upstream: upstream_name, ahead, behind, bad_rule } =
        branch_state(repo, &config, unborn_ok, false, stop)?;
    // The workspace status leaves the submodules' content out where the command route does (what changed inside is read
    // apart, `Git::count_changes_inside`); inside a submodule (`Rows::Whole`) it is read.
    let leave_content =
        rows == Rows::Workspace && can_leave_submodule_content(git, location, repo, &config, index.as_deref());
    let fold = config_bool(&config, "core.ignorecase").unwrap_or(false);
    let inputs = keep.then(|| {
        let (system, xdg) = git.standard_attribute_locations().map_or((None, None), |found| (found.system, found.xdg));
        // the file the rules are read from: the one `core.attributesFile` names, else the standard one
        let global = crate::native_patch::attributes::global_file(&config, xdg).ok().flatten();
        let info = location.common_directory.join("info").join("attributes");
        let worktree_config = location.git_directory.join("config.worktree");
        let sparse = [
            git_directory.join("info").join("sparse-checkout"),
            location.common_directory.join("info").join("sparse-checkout"),
        ];
        incremental::Inputs {
            index: stamp,
            tip,
            branch: branch.clone(),
            operation: before.operation.clone(),
            config: incremental::config_digest(&config),
            ignore: ignore.inputs(),
            files: incremental::files_digest(
                [system.as_deref(), global.as_deref()]
                    .into_iter()
                    .flatten()
                    .chain([info.as_path(), worktree_config.as_path()])
                    .chain(sparse.iter().map(PathBuf::as_path)),
            ),
            leave_content,
        }
    });
    // Only the journal's paths are read again when nothing else the rows depend on changed.
    let area = match (previous, &inputs) {
        (Some((kept, paths)), Some(inputs))
            if !index_missing
                && kept.inputs == *inputs
                && !kept.through_links
                && !incremental::too_many(paths.len(), kept.entries)
                && !kept.scanned_unread.iter().any(|unread| unread.reason == NOT_TEXT) =>
        {
            // (a report has the spelling of the disk)
            let composes = crate::same_names::composes(&config);
            let whole = paths.iter().filter(|path| composes && !path.is_ascii());
            let whole: Vec<_> = whole.map(|path| crate::same_names::composed(path)).collect();
            let tracked =
                index.as_deref().map_or(&[][..], |index| &index.entries).iter().map(|entry| entry.path.as_str());
            let alike = crate::same_names::tracked_alike(paths, tracked);
            let reported = paths.iter().map(String::as_str).chain(whole.iter().map(|path| &**path)).chain(alike);
            let area =
                incremental::Scope::new(reported, fold).with(&kept.always).with_exact(&kept.always, &kept.staged);
            (!area.is_everything()).then_some((area, kept))
        }
        _ => None,
    };
    let unread_before = exceptions.unread.len();
    let mut facts = ScanFacts::default();
    let looked = match index.as_deref() {
        Some(index) if rows == Rows::Tracked => {
            crate::native_stale::look(repo, directory, index, tip, &stat_rules(&config, Some(index)), stop)?
        }
        _ => None,
    };
    let scoped = match (looked, &area) {
        (Some(Looked::Changed(path)), _) => {
            Some(vec![workspace_change(&path, git2::Status::WT_MODIFIED).or_decline("a change is not described")?])
        }
        (Some(Looked::Paths { ask, stale }), _) => {
            let mut walked = crate::native_ignore::Walked { stale, ..Default::default() };
            if let Some(index) = index.as_deref() {
                in_other_spellings(directory, index, &config, &ask, &mut walked);
            }
            let scope = incremental::Scope::new([], fold).with(&ask).with_exact(&ask, &[]);
            collect_changes(
                git,
                location,
                repo,
                directory,
                index.as_deref(),
                &config,
                tip,
                rows,
                leave_content,
                &mut exceptions,
                &rules,
                &ignore,
                Some(&scope),
                Some(walked),
                &mut facts,
            )?
        }
        (None, Some((area, _))) => {
            let before = exceptions.clone();
            let changes = collect_changes(
                git,
                location,
                repo,
                directory,
                index.as_deref(),
                &config,
                tip,
                rows,
                leave_content,
                &mut exceptions,
                &rules,
                &ignore,
                Some(area),
                None,
                &mut facts,
            )?;
            if changes.is_none() {
                exceptions = before;
                facts = ScanFacts::default();
            }
            changes
        }
        (None, None) => None,
    };
    let incremental = scoped.is_some() && area.is_some();
    // The whole folder: our own walk looks at every file, and libgit2 is asked only about what looked different.
    let mut walked = None;
    let scoped = match (scoped, index.as_deref()) {
        (None, Some(index)) if rows != Rows::Tracked && !full_scan_only() => {
            let (scope, found) = walk_for_all(repo, directory, index, &config, tip, trees, &ignore, stop)?;
            walked = Some(found);
            match scope {
                Some(scope) => {
                    let before = exceptions.clone();
                    let changes = collect_changes(
                        git,
                        location,
                        repo,
                        directory,
                        Some(index),
                        &config,
                        tip,
                        rows,
                        leave_content,
                        &mut exceptions,
                        &rules,
                        &ignore,
                        Some(&scope),
                        walked.take(),
                        &mut facts,
                    )?;
                    if changes.is_none() {
                        exceptions = before;
                        facts = ScanFacts::default();
                    }
                    changes
                }
                None => None,
            }
        }
        (scoped, _) => scoped,
    };
    #[cfg(test)]
    FULL_SCANS.with(|scans| scans.set(scans.get() + usize::from(scoped.is_none())));
    let mut changes = match scoped {
        Some(changes) => changes,
        None => collect_changes(
            git,
            location,
            repo,
            directory,
            index.as_deref(),
            &config,
            tip,
            rows,
            leave_content,
            &mut exceptions,
            &rules,
            &ignore,
            None,
            walked,
            &mut facts,
        )?
        .or_decline("the scan of the working folder answered nothing")?,
    };
    if let (Rows::Whole | Rows::Read | Rows::ReadSetAside, Some(index)) = (rows, index.as_deref()) {
        let every_file = rows != Rows::Whole;
        add_unseen_edits(repo, directory, index, &config, &rules, every_file, &mut exceptions, &mut changes)?;
    }
    let mut scanned_unread: Vec<UnreadPath> = exceptions.unread[unread_before..].to_vec();
    if let (true, Some((area, kept))) = (incremental, &area) {
        // the rows and unread paths outside the journal's paths are the kept status's
        changes.extend(kept.status.changes.iter().filter(|change| !area.covers(&change.path)).cloned());
        let outside: Vec<UnreadPath> =
            kept.scanned_unread.iter().filter(|unread| !area.covers(&unread.path)).cloned().collect();
        exceptions.unread.extend(outside.iter().cloned());
        scanned_unread.extend(outside);
        // the index and HEAD are the kept ones: so are the paths where they differ
        facts.always = kept.always.clone();
        facts.staged = kept.staged.clone();
    }
    if !index_missing && Some(index_stamp(&index_path).or_decline("the index cannot be read")?) != stamp
        || (!git.is_native() && lock.exists())
        || !in_progress(git_directory).is_ok_and(|now| now == before)
    {
        return Err(Decline::transient("the checkout changed while it was read"));
    }
    // Git's order: changed paths by name, then the unmerged ones, then the untracked ones.
    changes.sort_by(|a, b| {
        (a.is_untracked, a.is_unmerged)
            .cmp(&(b.is_untracked, b.is_unmerged))
            .then_with(|| a.path.as_bytes().cmp(b.path.as_bytes()))
    });
    let status = RepositoryStatus {
        head: tip.map(|tip| tip.to_string()),
        branch,
        upstream: upstream_name,
        ahead,
        behind,
        changes,
        operation: before.operation,
        merge_heads: before.merge_heads,
        // `git status --ignore-submodules=dirty` (a submodule is listed when its recorded commit moved) unless a
        // configuration sets a rule; the whole status, as `git status` without the option, otherwise.
        submodule_content: !leave_content,
        unread: unread_sorted(std::mem::take(&mut exceptions.unread)),
        refused: None,
        notes: notes_sorted(std::mem::take(&mut exceptions.notes).into_iter().chain(bad_rule).collect()),
    };
    // (an index that cannot be told from the next one is no base for the next status)
    let kept = inputs.filter(|_| stamp.is_none_or(|stamp| stamp.is_certain(begun))).map(|inputs| {
        let mut always = facts.always;
        always.extend(
            index.iter().flat_map(|index| index.entries.iter()).filter(|e| e.mode == 0o160000).map(|e| e.path.clone()),
        );
        always.sort();
        always.dedup();
        incremental::Kept {
            git_directory: git_directory.clone(),
            position: 0,
            inputs,
            status: status.clone(),
            scanned_unread,
            always,
            staged: facts.staged,
            entries: index.as_ref().map_or(0, |index| index.entries.len()),
            through_links: facts.through_links,
        }
    });
    Ok(StatusRead { status, kept, incremental })
}

/// Where HEAD stands: its commit, its branch, the branch it tracks and how far the two are apart.
struct BranchState {
    tip: Option<Oid>,
    branch: Option<String>,
    upstream: Option<String>,
    ahead: u32,
    behind: u32,
    /// For the person: a fetch rule that is none, which is why no upstream is shown.
    bad_rule: Option<String>,
}

/// `without_packed`: packed-refs or the upstream's file is known not to be readable. The upstream has its name from the
/// configuration then, also when its commit cannot be looked up, and no counts when the two cannot be compared.
fn branch_state(
    repo: &Repository,
    config: &git2::Config,
    unborn_ok: bool,
    without_packed: bool,
    stop: &dyn Fn() -> bool,
) -> Result<BranchState, Decline> {
    let unread =
        |error: git2::Error| Decline::new(format!("HEAD cannot be read ({})", crate::config_value::said(&error)));
    // HEAD must exist (an unborn branch is Git's, except for the built-in engine), and a detached HEAD has no branch.
    let (tip, branch, head_name) = match repo.head() {
        Ok(head) => {
            let tip = head.peel_to_commit().or_decline("HEAD does not point to a commit")?.id();
            let detached = repo.head_detached().map_err(unread)?;
            let branch = if detached { None } else { head.shorthand().ok().map(str::to_string) };
            (Some(tip), branch, head.name().ok().map(str::to_string))
        }
        Err(error) if unborn_ok && error.code() == git2::ErrorCode::UnbornBranch => {
            let reference = repo.find_reference("HEAD").map_err(unread)?;
            let target = reference
                .symbolic_target()
                .or_decline("HEAD cannot be read")?
                .or_decline("HEAD cannot be read")?
                .to_string();
            let branch = target.strip_prefix("refs/heads/").map(str::to_string);
            (None, branch, Some(target))
        }
        Err(error) if error.code() != git2::ErrorCode::UnbornBranch => return Err(unread(error)),
        Err(_) => return Err(Decline::new("HEAD does not point to a commit (an unborn branch)")),
    };
    let mut bad_rule = None;
    let mut upstream_name = None;
    let (mut ahead, mut behind) = (0u32, 0u32);
    if let (Some(branch_name), Some(head_name)) = (&branch, &head_name)
        && config_has(config, &format!("branch.{branch_name}.merge"))
        && let Some(full) = {
            let ids = Format::of(repo).or_decline("the object format cannot be read")?;
            match Upstreams::of_one(repo, config, ids).of(head_name.strip_prefix("refs/heads/").unwrap_or(branch_name))
            {
                Ok(followed) => followed,
                Err(unclear) => {
                    // (Git's `status --porcelain`, `add` and `commit` work: tests/native_unclear_upstream.rs)
                    let Some(why) = unclear.shown() else {
                        return Err(Decline::new(format!("the upstream branch name cannot be read ({unclear})")));
                    };
                    bad_rule = Some(format!(
                        "The upstream of {branch_name} can't be shown: {why}. Correct or remove it in the repository's \
                         configuration."
                    ));
                    None
                }
            }
        }
    {
        // `# branch.upstream` names the tracking branch even when it is gone (and then there is no `# branch.ab`).
        let full = full.as_str();
        // (one that is damaged, or leads to nothing that is here, is for Git's status as good as gone, too:
        // tests/native_broken_loose.rs)
        match repo.find_reference(full) {
            Ok(tracking) => {
                let upstream_tip = tracking.peel_to_commit().ok().map(|commit| commit.id());
                if let (Some(tip), Some(upstream_tip)) = (tip, upstream_tip)
                    && tip != upstream_tip
                {
                    // The same count as `rev-list --left-right --count`: commits on either side of the merge base.
                    let stop = StopWhen(stop);
                    let counted =
                        Ancestry::open_with(repo, config, &stop).and_then(|mut walk| walk.apart(tip, upstream_tip));
                    let (left, right) = match counted {
                        Ok(counted) => counted,
                        Err(error) if error.is::<Cancelled>() => {
                            return Err(Decline::new(crate::scan_gate::SUPERSEDED));
                        }
                        // (whether a commit is replaced is in packed-refs, too)
                        Err(_) if without_packed => Default::default(),
                        Err(error) => {
                            let why = format!("the branch and its upstream could not be compared: {error}");
                            return Err(Decline::new(why));
                        }
                    };
                    ahead = u32::try_from(left).or_decline("the branch is too far ahead")?;
                    behind = u32::try_from(right).or_decline("the branch is too far behind")?;
                }
                upstream_name = Some(short_reference(full));
            }
            Err(error) if error.code() == git2::ErrorCode::NotFound || error.class() == git2::ErrorClass::Reference => {
                upstream_name = Some(short_reference(full))
            }
            Err(_) if without_packed => upstream_name = Some(short_reference(full)),
            Err(_) => return Err(Decline::new("the upstream branch cannot be read")),
        }
    }
    Ok(BranchState { tip, branch, upstream: upstream_name, ahead, behind, bad_rule })
}

/// What a refused status still gives: HEAD, the branch, the upstream and the operation, which need neither the index
/// nor the working folder. The checkout opens with these, History and the branches work, and Changes shows `refusal`.
pub(crate) fn read_status_basics(
    git: &Git,
    location: &RepositoryLocation,
    refusal: String,
    without_packed: bool,
) -> Result<RepositoryStatus, Decline> {
    let directory = location.worktree_path.as_ref().or_decline("the repository has no working folder")?;
    let lease = git.engine().open(git, directory, location).or_decline("the repository cannot be opened")?;
    let repo = lease.repository();
    let config = crate::config_value::as_they_are(repo).or_decline("the configuration cannot be read")?;
    let BranchState { tip, branch, upstream, ahead, behind, bad_rule } =
        branch_state(repo, &config, true, without_packed, &|| false)?;
    // (an operation that is not known keeps the actions off, as one in progress does)
    let InProgress { operation, merge_heads } = in_progress(&location.git_directory)
        .unwrap_or_else(|error| InProgress { operation: Some(error.to_string()), merge_heads: Vec::new() });
    Ok(RepositoryStatus {
        head: tip.map(|tip| tip.to_string()),
        branch,
        upstream,
        ahead,
        behind,
        changes: Vec::new(),
        operation,
        merge_heads,
        submodule_content: true,
        unread: Vec::new(),
        refused: Some(refusal),
        notes: bad_rule.into_iter().collect(),
    })
}

/// `refs/remotes/origin/main` as `origin/main`, `refs/heads/main` as `main`, `refs/tags/v1` as `v1` (an upstream's short name).
fn short_reference(full: &str) -> String {
    let places = ["refs/remotes/", "refs/heads/", "refs/tags/"];
    places.iter().find_map(|place| full.strip_prefix(place)).unwrap_or(full).to_string()
}

/// How the stat data of the index entries are compared (`native_stale`).
fn stat_rules(config: &git2::Config, index: Option<&IndexFile>) -> crate::native_stale::StatRules {
    crate::native_stale::StatRules {
        trust_ctime: config_bool(config, "core.trustctime").unwrap_or(true),
        minimal: config.get_string("core.checkstat").is_ok_and(|value| value.eq_ignore_ascii_case("minimal")),
        index_time: index.map_or(0, |index| index.timestamp),
    }
}

/// How many working files were read to be compared, by every status of this process.
#[cfg(test)]
pub(crate) static FILES_READ: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
thread_local! {
    /// Only libgit2's own scan of the whole folder is used, as before `walk_for_all`: the tests compare both.
    pub(crate) static FULL_SCAN_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How many statuses of this thread needed that scan.
    pub(crate) static FULL_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many submodules libgit2 was asked about by the statuses of this thread. It reads `.gitmodules` for each.
    pub(crate) static DESCRIBED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn full_scan_only() -> bool {
    #[cfg(test)]
    return FULL_SCAN_ONLY.get();
    #[cfg(not(test))]
    false
}

/// How many paths of a checkout libgit2 is asked about by name. One costs it more than in its scan of the whole folder, which
/// then looks at every other file again: of 20,000 files 5,000 were cheaper by name and all of them were not, on a network disk
/// 2,000 were much cheaper by name.
fn ask_at_most(entries: usize) -> usize {
    crate::native_stale::ASK_AT_MOST.max(entries / 2)
}

/// Walks the working folder once: the untracked files, and of every tracked file whether it looks as its index entry says.
/// What is staged, gone, a link instead of a file or has another executable bit is known then (`native_rows`). With it the paths
/// libgit2 is to be asked about: those of another kind than their entry, unmerged ones, submodules. None when only libgit2's own scan of the whole
/// folder can answer: too many such paths, a name that is not text, a link that the walk read through.
#[allow(clippy::too_many_arguments)]
fn walk_for_all(
    repo: &Repository,
    directory: &Path,
    index: &IndexFile,
    config: &git2::Config,
    tip: Option<Oid>,
    trees: Trees,
    ignore: &crate::native_ignore::Ignore,
    stop: &dyn Fn() -> bool,
) -> Result<(Option<crate::native_incremental::Scope>, crate::native_ignore::Walked), Decline> {
    checkpoint(stop)?;
    let fold = config_bool(config, "core.ignorecase").unwrap_or(false);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8));
    let tracked = crate::native_ignore::Tracked::new(Some(index), fold)
        .with_stat(stat_rules(config, Some(index)))
        .with_every_file(
            config_bool(config, "core.filemode") != Some(false),
            config_bool(config, "core.symlinks") != Some(false),
        );
    let staged = || crate::native_rows::staged(repo, index, tip, trees);
    let failed = || Err(Decline::new("the walk of the working folder failed"));
    let walk = || ignore.walk(&tracked, threads);
    let (walked, staged) = if index.entries.len() < FILES_FOR_A_THREAD {
        // one after the other: a thread's start can take longer than both
        let walked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(walk)).unwrap_or_else(|_| failed());
        (walked, staged())
    } else {
        std::thread::scope(|scope| {
            let walking = scope.spawn(walk);
            let staged = staged();
            (walking.join().unwrap_or_else(|_| failed()), staged)
        })
    };
    let (mut walked, staged) = (walked?, staged?);
    checkpoint(stop)?;
    walked.every_file = true;
    let staged_is_text = staged.is_some();
    walked.known.staged = staged.unwrap_or_default();
    let mut ask: std::collections::BTreeSet<String> = std::mem::take(&mut walked.ask).into_iter().collect();
    ask.extend(walked.known.to_ask().cloned());
    let mut folders = crate::native_rows::Folders::new(directory, fold, crate::same_names::composes(config));
    for entry in tracked.not_met() {
        if entry.stage == 0 && !entry.intent_to_add {
            match folders.at(&entry.path) {
                Found::Nothing if entry.is_regular_file() => {
                    walked.known.gone.push(entry.path.clone());
                    continue;
                }
                Found::OtherSpelling(there) if tracked.meet_by_name(index, entry, directory, &there, &mut walked) => {
                    continue;
                }
                _ => {}
            }
        }
        if entry.stage == 0 && entry.mode != 0o160000 {
            walked.gone.push(entry.path.clone());
        }
        ask.insert(entry.path.clone());
    }
    let answers = staged_is_text
        && ask.len() <= ask_at_most(index.entries.len())
        && walked.through_links.is_empty()
        && walked.unread.is_empty() // (what could not be read must not look deleted)
        && !index.entries.iter().any(|entry| entry.invalid_text);
    let ask: Vec<String> = ask.into_iter().collect();
    let scope = answers.then(|| crate::native_incremental::Scope::new([], fold).with(&ask).with_exact(&ask, &[]));
    Ok((scope, walked))
}

/// Of the paths libgit2 is to be asked about, compares those that the disk has under another spelling of their letters only.
fn in_other_spellings(
    directory: &Path,
    index: &IndexFile,
    config: &git2::Config,
    ask: &[String],
    walked: &mut crate::native_ignore::Walked,
) {
    if !crate::same_names::both_spellings() || ask.iter().all(|path| path.is_ascii()) {
        return;
    }
    let fold = config_bool(config, "core.ignorecase").unwrap_or(false);
    let tracked =
        crate::native_ignore::Tracked::new(None, fold).with_stat(stat_rules(config, Some(index))).with_every_file(
            config_bool(config, "core.filemode") != Some(false),
            config_bool(config, "core.symlinks") != Some(false),
        );
    let mut folders = crate::native_rows::Folders::new(directory, fold, crate::same_names::composes(config));
    for path in ask.iter().filter(|path| !path.is_ascii()) {
        if let Some(entry) = index.find(path).filter(|entry| !entry.assume_valid && !entry.skip_worktree)
            && let Found::OtherSpelling(there) = folders.at(path)
        {
            tracked.meet_by_name(index, entry, directory, &there, walked);
        }
    }
}

/// Whether libgit2 calls a file deleted that the disk finds under another spelling of its letters.
fn in_other_spelling(directory: &Path, row: &git2::StatusEntry<'_>) -> bool {
    row.status().contains(git2::Status::WT_DELETED)
        && std::str::from_utf8(row.path_bytes())
            .is_ok_and(|path| !path.is_ascii() && std::fs::symlink_metadata(directory.join(path)).is_ok())
}

/// The records of `git status --porcelain=v2` for the checkout, from libgit2's status and the index.
#[allow(clippy::too_many_arguments)]
fn collect_changes(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    directory: &Path,
    index: Option<&IndexFile>,
    config: &git2::Config,
    tip: Option<Oid>,
    rows: Rows,
    leave_content: bool,
    exceptions: &mut IndexExceptions,
    rules: &ConversionRules<'_>,
    ignore: &crate::native_ignore::Ignore,
    area: Option<&crate::native_incremental::Scope>,
    // what a look at the tracked files (`native_stale::look`) or a walk (`walk_for_all`) found: the folder is not walked again
    looked_at: Option<crate::native_ignore::Walked>,
    facts: &mut ScanFacts,
) -> Result<Option<Vec<Change>>, Decline> {
    // `status.renames` falls back to `diff.renames`; true and "copies" detect, "copies" also copies, which are shown as
    // renames only, and the status says so.
    let renames = rows == Rows::Workspace
        && match renames_wanted(config).map_err(|unusable| Decline::new(unusable.to_string()))? {
            Renames::Paired { copies } => {
                if copies {
                    exceptions.notes.push(
                        "status.renames is \"copies\": copies of files are listed as new files, only renames are paired"
                            .to_string(),
                    );
                }
                true
            }
            Renames::Apart => false,
        };
    let mut options = StatusOptions::new();
    // The untracked files are listed by `native_ignore`, by Git's rules: libgit2 drops a `!` rule it believes has no
    // effect, and leaves some files out of both of its lists.
    options
        .include_untracked(false)
        .include_ignored(false)
        // Git pairs the deleted and the created files itself (`native_renames`), in its own order of preference.
        .renames_head_to_index(false)
        .renames_index_to_workdir(false);
    if let Some(area) = area {
        // only the journal's paths: each a path or a folder (libgit2's path list takes a folder for what is below it)
        for path in area.pathspecs() {
            // a path libgit2 cannot take (a NUL in it) would be missing from the answer: the status is read in full
            if options.pathspec(path).is_err() {
                return Ok(None);
            }
        }
        options.disable_pathspec_match(true);
    }
    let nothing = area.is_some_and(|area| area.is_empty());
    // (after a look or a walk the area is only what libgit2 is asked about)
    let journal = area.filter(|_| looked_at.is_none());
    checkpoint(rules.stop)?;
    // Beside libgit2's walk (which compares the tracked files), the untracked files are listed by Git's rules.
    let fold = config_bool(config, "core.ignorecase").unwrap_or(false);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8));
    // The walk also names the tracked files that no longer look as their entry says: Git reads those again.
    let stat = stat_rules(config, index);
    let (statuses, walked) = if let Some(walked) = looked_at {
        ((!nothing).then(|| repo.statuses(Some(&mut options))), Ok(Some(walked)))
    } else if nothing {
        (None, Ok(Some(crate::native_ignore::Walked::default())))
    } else {
        let walk = || {
            let tracked = crate::native_ignore::Tracked::new(index, fold)
                .with_stat(stat)
                .without_untracked(rows == Rows::Tracked);
            match area {
                Some(area) => ignore.walk_scoped(&tracked, threads, area.roots()),
                None => ignore.walk(&tracked, threads).map(Some),
            }
        };
        let failed = || Err(Decline::new("the walk of the working folder failed"));
        if index.is_none_or(|index| index.entries.len() < FILES_FOR_A_THREAD) {
            // one after the other: a thread's start can take longer than both
            let statuses = repo.statuses(Some(&mut options));
            let walked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(walk)).unwrap_or_else(|_| failed());
            (Some(statuses), walked)
        } else {
            std::thread::scope(|scope| {
                let walking = scope.spawn(walk);
                let statuses = repo.statuses(Some(&mut options));
                let walked = walking.join().unwrap_or_else(|_| failed());
                (Some(statuses), walked)
            })
        }
    };
    let statuses = match statuses {
        Some(statuses) => Some(statuses.map_err(|error| unread_status(repo, &error))?),
        None => None,
    };
    let Some(mut walked) = walked? else { return Ok(None) };
    facts.through_links = !walked.through_links.is_empty();
    if area.is_some() && facts.through_links {
        // a link the whole walk reads through: only a full scan answers
        return Ok(None);
    }
    // (what is reported about the other spelling does not name the path of the index)
    facts.through_links |= !walked.known.there.is_empty();
    if journal.is_some()
        && crate::same_names::both_spellings()
        && statuses.iter().flat_map(|statuses| statuses.iter()).any(|row| in_other_spelling(directory, &row))
    {
        return Ok(None);
    }
    checkpoint(rules.stop)?;
    if area.is_some() && !walked.gone.is_empty() {
        // Our walk did not find these files, and libgit2 has to say the same. (One can be back by now, or be there under
        // another spelling: then the full scan answers.)
        let missing = git2::Status::WT_DELETED | git2::Status::WT_TYPECHANGE | git2::Status::CONFLICTED;
        let said: HashSet<Vec<u8>> = statuses
            .iter()
            .flat_map(|statuses| statuses.iter())
            .filter(|entry| entry.status().intersects(missing))
            .map(|entry| entry.path_bytes().to_vec())
            .collect();
        if !walked.gone.iter().all(|path| said.contains(path.as_bytes())) {
            return Ok(None);
        }
    }
    let verdicts = match index {
        Some(index) => {
            let stale = std::mem::take(&mut walked.stale);
            let whole = area.is_none() || walked.every_file;
            stale_verdicts(repo, directory, index, config, rules, stale, exceptions, rows == Rows::Tracked, whole)?
        }
        None => HashMap::new(),
    };
    let mut seen: HashSet<String> = HashSet::new();
    // Which stages each unmerged path has (1 base, 2 ours, 3 theirs): the letters of the `u` records.
    let mut stages: HashMap<&str, u8> = HashMap::new();
    if let Some(index) = index {
        for entry in index.entries.iter().filter(|e| e.stage != 0) {
            *stages.entry(entry.path.as_str()).or_insert(0) |= 1 << (entry.stage - 1);
        }
    }
    let head_tree = match tip {
        Some(tip) => Some(repo.find_commit(tip).and_then(|c| c.tree()).or_decline("HEAD's tree cannot be read")?),
        None => None,
    };
    // The staged deletions and additions Git may pair as renames: the row each is, and the file.
    let mut sources: Vec<(usize, Candidate)> = Vec::new();
    let mut targets: Vec<(usize, Candidate)> = Vec::new();
    // Submodule rows, described once the renames are known (a moved submodule is no longer in `.gitmodules`).
    let mut submodules: Vec<(usize, git2::Status)> = Vec::new();
    let refused: HashSet<String> = exceptions.unread.iter().map(|unread| unread.path.clone()).collect();
    // tracked files that are there, below a junction in the place of a tracked folder (Git reads through it, libgit2 does not)
    let through: HashSet<String> = std::mem::take(&mut walked.through_links).into_iter().collect();
    // (a scan of everything has all rows; its answer about a path is the one that counts)
    let mut answered: Vec<Row> = area.map(|area| walked.known.rows(area)).unwrap_or_default();
    let by_libgit2 = statuses.iter().flat_map(|statuses| statuses.iter());
    answered.extend(by_libgit2.map(|entry| walked.known.corrected(Row::of(&entry))));
    answered.extend(walked.known.not_answered(&answered));
    if let Some(area) = area {
        // (one that the index has in other capitals, too, is named and not compared: `refused`)
        let staged = walked.known.staged_in_other_capitals(area, &answered);
        answered.extend(staged.into_iter().filter(|row| row.path.as_ref().is_ok_and(|path| !refused.contains(path))));
    }
    answered.retain(|row| !row.state.is_empty());
    if let Some(index) = index {
        answered.extend(crate::native_rows::additions_left_out(index, repo, head_tree.as_ref(), &answered, journal)?);
    }
    let beside = exceptions.submodules_there.clone();
    if !beside.is_empty() {
        let mut missing: HashMap<&String, git2::Status> = beside
            .iter()
            .filter(|(path, _)| journal.is_none_or(|area| area.covers(path)))
            .map(|(path, state)| (path, *state))
            .collect();
        for row in &mut answered {
            if let Some(state) = row.path.as_ref().ok().and_then(|path| missing.remove(path)) {
                row.state |= state; // (it is staged as well)
            }
        }
        // (one that did not move has no row where the content is left out; libgit2 would read all of `.gitmodules` for each: 3 ms
        // with 500 submodules)
        let missing = missing.into_iter().filter(|(path, state)| {
            !leave_content || *state != git2::Status::WT_MODIFIED || !is_at_the_recorded_commit(directory, index, path)
        });
        answered.extend(missing.map(|(path, state)| Row { path: Ok(path.clone()), state, staged: None }));
    }
    let mut conflicts: HashSet<&str> = HashSet::new();
    let mut changes: Vec<Change> = Vec::with_capacity(answered.len() + walked.files.len() + walked.nested.len());
    for (position, row) in answered.iter().enumerate() {
        if position % 256 == 255 {
            checkpoint(rules.stop)?;
        }
        let path = match &row.path {
            Ok(path) => path.as_str(),
            // A name that is not text: its file is named as unread, the others keep their rows.
            Err(name) => {
                if !refused.contains(name) {
                    exceptions.unread.push(UnreadPath { path: name.clone(), reason: NOT_TEXT.to_string() });
                }
                continue;
            }
        };
        if let Some(staged) = &row.staged {
            facts.staged.push(path.to_string());
            if matches!(staged.how, Delta::Added | Delta::Deleted) {
                facts.always.push(path.to_string());
            }
        }
        if refused.contains(path) {
            continue;
        }
        if !verdicts.is_empty() {
            seen.insert(path.to_string());
        }
        let mut state = row.state;
        if through.contains(path) && state.intersects(git2::Status::WT_DELETED | git2::Status::WT_TYPECHANGE) {
            state &= !(git2::Status::WT_DELETED | git2::Status::WT_TYPECHANGE);
            if state.is_empty() {
                match verdicts.get(path) {
                    Some(Verdict::Modified) => state = git2::Status::WT_MODIFIED,
                    Some(Verdict::Unread(reason)) => {
                        exceptions.unread.push(UnreadPath { path: path.to_string(), reason: reason.clone() });
                        continue;
                    }
                    _ => continue,
                }
            }
        }
        if exceptions.unchecked.contains(index, path) {
            // Git does not look at the working file of an assume-unchanged or skip-worktree entry.
            state &= !(git2::Status::WT_MODIFIED | git2::Status::WT_DELETED | git2::Status::WT_TYPECHANGE);
            if state.is_empty() {
                continue;
            }
        }
        // A file whose stat data no longer fits its entry: Git's own answer (the shared converter), not libgit2's.
        let verdict = verdicts.get(path);
        match verdict {
            Some(Verdict::Unread(reason)) => {
                exceptions.unread.push(UnreadPath { path: path.to_string(), reason: reason.clone() });
                continue;
            }
            Some(Verdict::Modified) if !state.contains(git2::Status::WT_TYPECHANGE) => {
                state |= git2::Status::WT_MODIFIED;
            }
            Some(Verdict::Clean)
                if !state.contains(git2::Status::WT_TYPECHANGE)
                    && !executable_bit_changed(index, directory, path, config_bool(config, "core.filemode")) =>
            {
                state &= !git2::Status::WT_MODIFIED;
                if state.is_empty() {
                    continue;
                }
            }
            _ => {}
        }
        if state.contains(git2::Status::CONFLICTED) {
            let mask = stages.get(path).copied().or_decline("a conflicted path has no unmerged index entries")?;
            let letters = match mask {
                0b001 => "DD",
                0b010 => "AU",
                0b100 => "UA",
                0b011 => "UD",
                0b101 => "DU",
                0b110 => "AA",
                _ => "UU",
            };
            // (libgit2 has a second one where another name differs only in capitals)
            if !conflicts.insert(path) {
                continue;
            }
            let mut codes = letters.chars();
            let mut change = plain_change(path);
            change.index_code = codes.next().unwrap_or('U');
            change.worktree_code = codes.next().unwrap_or('U');
            change.is_unmerged = true;
            changes.push(change);
            continue;
        }
        // A submodule is a gitlink in the index or in HEAD, which can only differ where something is staged (the deltas'
        // modes are not asked: git2 panics on modes it does not know).
        let in_head = row.staged.as_ref().filter(|staged| staged.how != Delta::Added);
        let gitlink = index.and_then(|index| index.find(path)).is_some_and(|entry| entry.mode == 0o160000)
            || in_head.is_some_and(|staged| head_mode(&head_tree, path, staged) == 0o160000);
        if gitlink && rows == Rows::ReadSetAside {
            continue;
        }
        // (with another executable bit or as another type it is changed, whatever its content)
        if verdict.is_none()
            && !beside.contains_key(path)
            && state.intersects(git2::Status::WT_MODIFIED | git2::Status::WT_TYPECHANGE)
            && !walked.known.changed.contains_key(path)
        {
            // Only a file libgit2 found different in the working folder can be converted differently by Git.
            match rules.of(path) {
                Ok(Conversion::None) => {}
                Ok(Conversion::Lfs) => {
                    // The pointer of the index against the working file (`native_lfs`); a type change is Git's to read.
                    let verdict = if state.contains(git2::Status::WT_TYPECHANGE) {
                        None
                    } else {
                        lfs_verdict(repo, index, directory, path, rules)
                    };
                    match verdict {
                        Some(crate::native_lfs::Verdict::Unchanged) => {
                            // The content is the pointer's; a changed executable bit is still a change to Git
                            // (`core.filemode`), and libgit2 reported this row for it.
                            if !executable_bit_changed(index, directory, path, config_bool(config, "core.filemode")) {
                                state &= !git2::Status::WT_MODIFIED;
                                if state.is_empty() {
                                    continue;
                                }
                            }
                        }
                        Some(crate::native_lfs::Verdict::Modified) => {}
                        None => {
                            checkpoint(rules.stop)?;
                            exceptions.unread.push(UnreadPath {
                                path: path.to_string(),
                                reason: "it is an LFS file that could not be compared with its pointer".into(),
                            });
                            continue;
                        }
                    }
                }
                Ok(Conversion::Other(reason)) | Err(reason) => {
                    exceptions.unread.push(UnreadPath { path: path.to_string(), reason });
                    continue;
                }
            }
        }
        let change = match workspace_change(path, state) {
            Some(change) => change,
            None => return Err(Decline::new("a change is a kind that is not described yet")),
        };
        if let Some(staged) = &row.staged
            && !state.contains(git2::Status::CONFLICTED)
        {
            match staged.how {
                Delta::Added => targets.push((
                    changes.len(),
                    Candidate {
                        path: path.to_string(),
                        id: staged.new,
                        mode: index.and_then(|index| index.find(path)).map_or(0, |entry| entry.mode),
                    },
                )),
                Delta::Deleted => sources.push((
                    changes.len(),
                    Candidate { path: path.to_string(), id: staged.old, mode: head_mode(&head_tree, path, staged) },
                )),
                _ => {}
            }
        }
        if gitlink {
            submodules.push((changes.len(), state));
        }
        changes.push(change);
    }
    // A stale file libgit2 did not list at all (it found the file as it was committed) and Git does.
    for (path, verdict) in &verdicts {
        if seen.contains(path) || refused.contains(path) {
            continue;
        }
        match verdict {
            Verdict::Modified => {
                changes
                    .push(workspace_change(path, git2::Status::WT_MODIFIED).or_decline("a change is not described")?);
            }
            Verdict::Unread(reason) => {
                exceptions.unread.push(UnreadPath { path: path.clone(), reason: reason.clone() })
            }
            Verdict::Clean => {}
        }
    }
    // The untracked files, as `git status --untracked-files=all` lists them.
    for (path, reason) in walked.unread {
        exceptions.unread.push(UnreadPath { path, reason });
    }
    for path in walked.files.into_iter().chain(walked.nested) {
        if refused.contains(&path) {
            continue;
        }
        let mut change = plain_change(&path);
        change.index_code = '?';
        change.worktree_code = '?';
        change.is_untracked = true;
        changes.push(change);
    }
    // Renames, as Git pairs them.
    let mut gone = vec![false; changes.len()];
    let mut moved_submodule: HashMap<usize, ()> = HashMap::new();
    if renames && !sources.is_empty() && !targets.is_empty() {
        sources.sort_by(|a, b| a.1.path.as_bytes().cmp(b.1.path.as_bytes()));
        targets.sort_by(|a, b| a.1.path.as_bytes().cmp(b.1.path.as_bytes()));
        let (source_rows, from): (Vec<usize>, Vec<Candidate>) = sources.into_iter().unzip();
        let (target_rows, to): (Vec<usize>, Vec<Candidate>) = targets.into_iter().unzip();
        let limit = config
            .get_i64("diff.renamelimit")
            .ok()
            .filter(|limit| *limit > 0)
            .map_or(STATUS_RENAME_LIMIT, |limit| limit as usize);
        let drivers = OnceCell::new();
        let unread = RefCell::new(None);
        // (a rule that cannot be told costs no row: the content decides then, and the status says so)
        let rule = |path: &str| {
            let told =
                rules.attributes.as_ref().map_err(|reason| Decline::new(reason.clone())).and_then(|attributes| {
                    let resolved = attributes.resolve(path, &rules.index)?;
                    drivers_once(&drivers, config)?.rule(&resolved.get("diff"))
                });
            told.or_else(|reason| {
                unread.borrow_mut().get_or_insert_with(|| {
                    format!("renames are paired without the diff attributes of the files: {path}: {reason}")
                });
                Ok(ContentRule::Look)
            })
        };
        let blobs = RepositoryBlobs::new(repo, &rule, rules.stop);
        let pairs = pair_renames(&from, &to, limit, &blobs)?;
        exceptions.notes.extend(unread.take());
        for pair in pairs {
            let (source_row, source) = (&source_rows[pair.source], &from[pair.source]);
            let target_row = &target_rows[pair.target];
            gone[*source_row] = true;
            changes[*target_row].index_code = 'R';
            changes[*target_row].old_path = Some(source.path.clone());
            if source.mode == 0o160000 {
                moved_submodule.insert(*target_row, ());
            }
        }
    }
    // (a word that Git does not know, with which it stops, leaves nothing out)
    let ignores = OnceCell::new();
    let rule_of = |path: &str| {
        let ignores = ignores.get_or_init(|| ignored_submodules::rules(git, location, config));
        ignores.as_ref().ok().and_then(|rules| rules.of(path.as_bytes()).ok().flatten()).unwrap_or(Ignore::None)
    };
    for (row, mut state) in submodules {
        if gone[row] {
            continue;
        }
        let path = changes[row].path.clone();
        let not_there = git2::Status::WT_DELETED | git2::Status::WT_TYPECHANGE;
        if state.intersects(not_there) && rule_of(&path) == Ignore::All {
            state.remove(not_there);
            changes[row].worktree_code = '.';
            if changes[row].index_code == '.' {
                gone[row] = true;
                continue;
            }
        }
        if walked.known.there.contains(&path) || beside.get(&path) == Some(&git2::Status::WT_MODIFIED) {
            changes[row].worktree_code = '.'; // (nothing is known of it yet)
        }
        let mut change = std::mem::replace(&mut changes[row], plain_change(&path));
        let old_path = change.old_path.take();
        let notes = exceptions.notes.len();
        let decided = describe_submodule(
            repo,
            config,
            &path,
            state,
            leave_content,
            if leave_content { Ignore::None } else { rule_of(&path) },
            &mut change,
            head_tree.as_ref(),
            index,
            &mut exceptions.notes,
        )?;
        if !decided {
            // the rest of the status stands; no row that could be acted on
            let reason = "a submodule's state could not be read: a pattern in it takes more work to match than the \
                          built-in engine does";
            exceptions.unread.push(UnreadPath { path, reason: reason.to_string() });
            gone[row] = true;
            continue;
        }
        // (libgit2 gave no row for one outside a sparse checkout, so nobody has asked its `ignore` setting yet)
        let is_ignored = !leave_content
            && change.worktree_code == 'M'
            && beside.get(&path) == Some(&git2::Status::WT_MODIFIED)
            && leaves_out_what_changed(repo, &path, rule_of(&path));
        if is_ignored || exceptions.unchecked.contains(index, &path) {
            // (what is staged is shown; Git was told not to look at its folder, or not to tell of this)
            change.worktree_code = '.';
            change.commit_moved = false;
            change.changed_inside = false;
        }
        if change.index_code == '.' && change.worktree_code == '.' {
            // only what changed inside it: with the content left out, Git does not list the submodule
            gone[row] = true;
            if beside.contains_key(&path) {
                exceptions.notes.truncate(notes); // (nothing changed: what was said of its row is about no row)
            }
        }
        if moved_submodule.contains_key(&row) {
            // A renamed row has no object ids in Git's record (only an ordinary row has them).
            change.head_object = None;
            change.index_object = None;
        }
        change.old_path = old_path;
        changes[row] = change;
    }
    let mut row = 0;
    changes.retain(|_| {
        row += 1;
        !gone[row - 1]
    });
    Ok(Some(changes))
}

/// Whether the submodule at `path` is checked out at the commit that the index records, as far as its files say it plainly.
/// False says nothing: libgit2 is asked then.
fn is_at_the_recorded_commit(directory: &Path, index: Option<&IndexFile>, path: &str) -> bool {
    let recorded = index.and_then(|index| index.oid(index.find(path)?).ok());
    let folder = SubmoduleFolder::to_read(directory, path);
    let head = folder.and_then(|folder| crate::submodule_details::plain_commit(&folder));
    recorded.zip(head).is_some_and(|(recorded, head)| recorded.to_string() == head)
}

/// Whether the index has the pointer of a Git LFS file at `path`.
fn is_pointer(repo: &Repository, index: &IndexFile, path: &str) -> bool {
    let id = index.find(path).and_then(|entry| index.oid(entry).ok());
    let small = |id: &Oid| {
        let size = repo.odb().and_then(|odb| odb.read_header(*id));
        size.is_ok_and(|(size, _)| size < crate::lfs::pointer::LIMIT)
    };
    let blob = id.filter(small).and_then(|id| repo.find_blob(id).ok());
    blob.is_some_and(|blob| crate::lfs::pointer::decode(blob.content()).is_some())
}

/// The rows of the files that Git was told not to look at, or with `every_file` of all that have no row yet, that are there and
/// are not what the index has. (A submodule is not judged here.)
#[allow(clippy::too_many_arguments)]
fn add_unseen_edits(
    repo: &Repository,
    directory: &Path,
    index: &IndexFile,
    config: &git2::Config,
    rules: &ConversionRules<'_>,
    every_file: bool,
    exceptions: &mut IndexExceptions,
    changes: &mut Vec<Change>,
) -> Result<(), Decline> {
    let listed: HashSet<&str> = changes
        .iter()
        .map(|change| change.path.as_str())
        .chain(exceptions.unread.iter().map(|unread| unread.path.as_str()))
        .collect();
    let mut edited: Vec<String> = Vec::new();
    let mut unread: Vec<UnreadPath> = Vec::new();
    let mut compared: Vec<crate::native_stale::Stale> = Vec::new();
    let every = index.entries.iter().filter(|entry| every_file && entry.stage == 0).map(|entry| &entry.path);
    let every = every.filter(|path| !exceptions.unchecked.contains(Some(index), path));
    for path in exceptions.unchecked.paths(index).chain(every).filter(|path| !listed.contains(path.as_str())) {
        let Some(entry) = index.find(path).filter(|entry| entry.mode != 0o160000) else { continue };
        let full = directory.join(path);
        let metadata = match std::fs::symlink_metadata(&full) {
            Ok(metadata) => metadata,
            Err(error) if crate::not_there::is_absent(&error) => {
                continue;
            }
            Err(error) => {
                unread.push(UnreadPath { path: path.clone(), reason: format!("it cannot be looked at ({error})") });
                continue;
            }
        };
        if metadata.is_dir() {
            // (what is in it has rows of its own)
            continue;
        }
        if metadata.is_file() && entry.is_regular_file() {
            if executable_bit_changed(Some(index), directory, path, config_bool(config, "core.filemode")) {
                edited.push(path.clone());
            } else {
                let resized =
                    entry.stat.size != 0 && entry.stat.size != crate::native_write::size_in_the_index(metadata.len());
                compared.push(crate::native_stale::Stale { path: path.clone(), resized, seen: None });
            }
            continue;
        }
        // a link, or something in the place of one (with `core.symlinks` off a link is a file that holds its target)
        let content = match std::fs::read_link(&full) {
            Ok(target) if !entry.is_regular_file() => Some(crate::native_write::worktree_guard::link_bytes(&target)),
            Err(_) if metadata.is_file() => crate::plain_file::read(&full).ok(),
            _ => None,
        };
        let id = index.oid(entry).map_err(|_| Decline::new("an id of the index cannot be read"))?;
        let same = content.is_some_and(|content| {
            Format::of_id(id).hash(git2::ObjectType::Blob, &content).is_ok_and(|found| found == id)
        });
        if !same {
            edited.push(path.clone());
        }
    }
    let nothing_left_out = IndexExceptions::default();
    if !compared.is_empty() {
        for (path, verdict) in
            stale_verdicts(repo, directory, index, config, rules, compared, &nothing_left_out, false, false)?
        {
            match verdict {
                // (the file of a pointer whose rule is gone is no edit: `lfs::only_here` compares it with its object)
                Verdict::Modified
                    if !exceptions.unchecked.contains(Some(index), &path) && is_pointer(repo, index, &path) => {}
                Verdict::Modified => edited.push(path),
                Verdict::Unread(reason) => unread.push(UnreadPath { path, reason }),
                Verdict::Clean => {}
            }
        }
    }
    for path in edited {
        changes.push(workspace_change(&path, git2::Status::WT_MODIFIED).or_decline("a change is not described")?);
    }
    exceptions.unread.extend(unread);
    Ok(())
}

/// Git's answer for each tracked file whose stat data no longer fits its index entry (`native_stale`): a file of another
/// size is modified without being read; any other is read, converted as Git converts it on the way in
/// (`native_status_stale`) and hashed, and is modified
/// when the id is not the entry's. Not given: an LFS file (compared with its pointer by its own rule), an entry Git does
/// not look at, a file that vanished (libgit2's answer). Named, not guessed: what the shared converter does not do.
///
/// With `one_is_enough` the files after the first modified one are left out.
#[allow(clippy::too_many_arguments)]
fn stale_verdicts(
    repo: &Repository,
    directory: &Path,
    index: &IndexFile,
    config: &git2::Config,
    rules: &ConversionRules<'_>,
    stale: Vec<crate::native_stale::Stale>,
    exceptions: &IndexExceptions,
    one_is_enough: bool,
    whole: bool,
) -> Result<HashMap<String, Verdict>, Decline> {
    use crate::native_patch::convert::{Converter, SafeCrlf};
    if stale.is_empty() {
        rules.notes.keep(directory, Default::default(), whole);
        return Ok(HashMap::new());
    }
    let known = rules.notes.of(directory);
    let notes = std::cell::RefCell::new(crate::native_notes::Checkout::new());
    // `git status` compares without the safecrlf check (it writes nothing).
    let converter = Converter::from_config(config).map(|mut converter| {
        converter.safecrlf = SafeCrlf::Off;
        converter
    });
    let mut verdicts = HashMap::new();
    let mut waiting: Vec<Compared> = Vec::new();
    // Compares the files with their entries; true when that is enough.
    let compare = |files: Vec<Compared>, verdicts: &mut HashMap<String, Verdict>| -> Result<bool, Decline> {
        checkpoint(rules.stop)?;
        let hashes = hashes_of(directory, &converter, &files, rules.stop);
        for (file, hashed) in files.into_iter().zip(hashes) {
            checkpoint(rules.stop)?;
            let full = directory.join(&file.path);
            let hashed = hashed.unwrap_or_else(|| {
                hash_of(&full, &converter, &file, &mut || match repo.find_blob(file.id) {
                    Ok(blob) => Ok(Some(blob.content().to_vec())),
                    Err(error) => Err(error.to_string()),
                })
            });
            match hashed {
                Ok(hash) => {
                    if let (true, Some(seen)) = (hash == file.id, file.seen) {
                        let note = crate::native_notes::Note { seen, id: file.id, plan: file.plan };
                        notes.borrow_mut().insert(file.path.clone(), note);
                    }
                    verdicts.insert(file.path, if hash == file.id { Verdict::Clean } else { Verdict::Modified });
                    if one_is_enough && hash != file.id {
                        return Ok(true);
                    }
                }
                // A file that went away or could not be opened: libgit2's answer stands (a deleted file is its row).
                Err(_) if std::fs::symlink_metadata(&full).is_err() => {}
                Err(reason) => {
                    let reason = format!("it could not be compared with its entry ({reason})");
                    verdicts.insert(file.path, Verdict::Unread(reason));
                }
            }
        }
        Ok(false)
    };
    for (position, item) in stale.into_iter().enumerate() {
        if position % 64 == 63 {
            checkpoint(rules.stop)?;
        }
        if exceptions.unchecked.contains(Some(index), &item.path) {
            continue;
        }
        let Some(entry) = index.find(&item.path) else { continue };
        if item.resized {
            verdicts.insert(item.path, Verdict::Modified);
            continue;
        }
        let plan = match rules.classify(&converter, &item.path) {
            // An LFS file is compared with its pointer, as for the rows libgit2 reports.
            Ok(Class::Lfs) => {
                let verdict = match lfs_verdict(repo, Some(index), directory, &item.path, rules) {
                    Some(crate::native_lfs::Verdict::Unchanged) => Verdict::Clean,
                    Some(crate::native_lfs::Verdict::Modified) => Verdict::Modified,
                    None => Verdict::Unread("it is an LFS file that could not be compared with its pointer".into()),
                };
                verdicts.insert(item.path, verdict);
                continue;
            }
            Ok(Class::Plain(plan)) => plan,
            Err(reason) => {
                verdicts.insert(item.path, Verdict::Unread(reason));
                continue;
            }
        };
        let Ok(id) = index.oid(entry) else { continue };
        let seen = item.seen.and_then(|seen| seen.settled(&directory.join(&item.path), rules.begun));
        if let (Some(seen), Some(note)) = (seen, known.get(&item.path))
            && *note == (crate::native_notes::Note { seen, id, plan })
        {
            notes.borrow_mut().insert(item.path.clone(), *note);
            verdicts.insert(item.path, Verdict::Clean);
            continue;
        }
        waiting.push(Compared { path: item.path, id, plan, size: u64::from(entry.stat.size), seen });
        // (all together otherwise, so that the threads are started once)
        if one_is_enough && waiting.len() == TOGETHER && compare(std::mem::take(&mut waiting), &mut verdicts)? {
            return Ok(verdicts);
        }
    }
    let enough = compare(waiting, &mut verdicts)?;
    rules.notes.keep(directory, notes.take(), whole && !enough);
    Ok(verdicts)
}

/// A file whose content is compared with its entry.
struct Compared {
    path: String,
    id: Oid,
    plan: crate::native_patch::convert::Plan,
    /// The entry's size, which is the file's too (or 0, where Git left the size out).
    size: u64,
    /// What it looked like before, when a note can be made of it.
    seen: Option<crate::native_notes::Seen>,
}

impl Compared {
    /// Nothing is converted: the id is the one of the file's own bytes.
    fn is_whole(&self) -> bool {
        self.plan.is_identity()
    }
}

/// So many files are hashed before the scan that needs only one modified file looks for it.
const TOGETHER: usize = 1024;
/// The calling thread hashes alone for so long, and by what it has done then the others are started: files in memory and
/// files on a slow disk differ a hundredfold.
const ALONE: Duration = Duration::from_millis(2);
/// A thread is started for each of these that would be left to do: with less, starting it takes longer than it saves.
const TIME_FOR_A_THREAD: Duration = Duration::from_millis(3);
/// To open and read a file, in nanoseconds, and to hash a byte: only how the two compare matters. Measured by
/// `reading_and_hashing_on_several_threads` (tests/native_reftable_costs.rs) on 1, 2, 4 and 8 threads, in ms, with the files
/// in memory: 200 files of 5 KB 5.3, 2.7, 2.8, 2.9; 5,000 of them 136, 70, 52, 41; 200 files of 100 KB 71, 36, 18, 20. On a
/// network folder, not in memory: 200 files of 5 KB 54, 29, 18, 13; 5,000 files of 5 bytes 2,209, 1,717, 530, 395. (A local
/// disk was not measured.)
const WORK_FOR_A_FILE: f64 = 10_000.0;
const WORK_FOR_A_BYTE: f64 = 3.5;

fn work_of(file: &Compared) -> f64 {
    WORK_FOR_A_FILE + file.size as f64 * WORK_FOR_A_BYTE
}

/// How many threads hash the files that are left, when `done` of the work took so long.
fn threads_to_hash(done: f64, took: Duration, left: f64, processors: usize) -> usize {
    if done <= 0.0 {
        return 1;
    }
    let time = took.as_secs_f64() * left / done;
    // (`as` takes a number that is too big as the biggest)
    ((time / TIME_FOR_A_THREAD.as_secs_f64()) as usize).clamp(1, processors.clamp(1, 8))
}

/// With fewer tracked files the walk is done after libgit2's, not beside it.
const FILES_FOR_A_THREAD: usize = 500;
/// A file that is converted is read whole. A bigger one is left to the calling thread, so that several of them are never
/// in memory together. (A file that is not converted is hashed piece by piece.)
const CONVERTED_BY_HELPERS: u64 = 1024 * 1024;

/// The id each file has now. None for one that is left to the caller: a big one, or one whose conversion asks for the
/// index's copy; all of them may be None once `stop` says so, which the caller asks again.
fn hashes_of(
    directory: &Path,
    converter: &Result<crate::native_patch::convert::Converter, String>,
    files: &[Compared],
    stop: &dyn Fn() -> bool,
) -> Vec<Option<Result<Oid, String>>> {
    let processors = std::thread::available_parallelism().map_or(1, |n| n.get());
    hashes_by(directory, converter, files, stop, ALONE, &|done, took, left| {
        let work = |files: &[Compared]| files.iter().map(work_of).sum::<f64>();
        threads_to_hash(work(done), took, work(left), processors)
    })
}

/// The files hashed by the calling thread alone, the time it took and the files that are left: how many threads hash those.
type Threads<'a> = &'a dyn Fn(&[Compared], Duration, &[Compared]) -> usize;

fn hashes_by(
    directory: &Path,
    converter: &Result<crate::native_patch::convert::Converter, String>,
    files: &[Compared],
    stop: &dyn Fn() -> bool,
    alone: Duration,
    threads: Threads<'_>,
) -> Vec<Option<Result<Oid, String>>> {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let hashes: Vec<OnceLock<Result<Oid, String>>> = files.iter().map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    let begun = Instant::now();
    // For so long, or to the end. Only the calling thread can ask `stop`; it tells the others.
    let hash = |stop: Option<&dyn Fn() -> bool>, limit: Option<Duration>| {
        while limit.is_none_or(|limit| begun.elapsed() < limit) {
            if stop.is_some_and(|stop| stop()) {
                stopped.store(true, Ordering::Relaxed);
            }
            if stopped.load(Ordering::Relaxed) {
                return;
            }
            let place = next.fetch_add(1, Ordering::Relaxed);
            let Some(file) = files.get(place) else { return };
            let full = directory.join(&file.path);
            if !file.is_whole() && !std::fs::metadata(&full).is_ok_and(|found| found.len() <= CONVERTED_BY_HELPERS) {
                continue;
            }
            let mut asked = false;
            let hashed = hash_of(&full, converter, file, &mut || {
                asked = true;
                Err("the index's copy is needed".to_string())
            });
            if !asked {
                let _ = hashes[place].set(hashed);
            }
        }
    };
    hash(Some(stop), Some(alone));
    let (done, left) = files.split_at(next.load(Ordering::Relaxed).min(files.len()));
    if !left.is_empty() && !stopped.load(Ordering::Relaxed) {
        let threads = threads(done, begun.elapsed(), left);
        std::thread::scope(|scope| {
            for _ in 1..threads {
                scope.spawn(|| hash(None, None));
            }
            hash(Some(stop), None);
        });
    }
    hashes.into_iter().map(OnceLock::into_inner).collect()
}

/// The id Git would give the file `full`; `blob` is the index's copy, which some conversions ask for.
fn hash_of(
    full: &Path,
    converter: &Result<crate::native_patch::convert::Converter, String>,
    file: &Compared,
    blob: &mut dyn FnMut() -> Result<Option<Vec<u8>>, String>,
) -> Result<Oid, String> {
    use crate::native_patch::convert::Stopped;
    #[cfg(test)]
    FILES_READ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let ids = Format::of_id(file.id);
    if file.is_whole() {
        return ids.hash_file(git2::ObjectType::Blob, full).map_err(|error| error.to_string());
    }
    if std::fs::metadata(full).map_err(|error| error.to_string())?.len() > CONVERTED_FILE_LIMIT {
        return Err("it is converted and larger than the built-in engine reads".to_string());
    }
    let bytes = crate::plain_file::read(full).map_err(|error| error.to_string())?;
    let converter = converter.as_ref().map_err(|reason| reason.clone())?;
    let converted = converter.to_git(file.plan, &file.path, bytes, blob).map_err(|stopped| match stopped {
        Stopped::Safecrlf(text) | Stopped::Cannot(text) => text,
    })?;
    ids.hash(git2::ObjectType::Blob, &converted).map_err(|error| error.to_string())
}

/// Converted files above this are not read to be compared (the file is named instead).
const CONVERTED_FILE_LIMIT: u64 = 256 * 1024 * 1024;

/// An LFS file of the working folder against the pointer in the index.
fn lfs_verdict(
    repo: &Repository,
    index: Option<&IndexFile>,
    directory: &Path,
    path: &str,
    rules: &ConversionRules<'_>,
) -> Option<crate::native_lfs::Verdict> {
    let index = index?;
    let entry = index.find(path)?;
    let id = index.oid(entry).ok()?;
    // A blob above a pointer's size is not a pointer: it is compared as such without reading it.
    let (size, _) = repo.odb().ok()?.read_header(id).ok()?;
    if size > 1024 {
        // Not a pointer: the clean filter would write one, so the file is modified.
        return Some(crate::native_lfs::Verdict::Modified);
    }
    let content = repo.find_blob(id).ok()?.content().to_vec();
    rules.lfs.compare(&crate::native_lfs::key(directory, path), &directory.join(path), &content, rules.stop)
}

/// Whether the executable bit of the working file differs from the index entry's, which Git reports as a change when
/// `core.filemode` is true (its default). Where the file system has no such bit (Windows) a file is not executable, as
/// Git for Windows reads it.
fn executable_bit_changed(index: Option<&IndexFile>, directory: &Path, path: &str, filemode: Option<bool>) -> bool {
    if filemode == Some(false) {
        return false;
    }
    let Some(entry) = index.and_then(|index| index.find(path)) else { return false };
    if !entry.is_regular_file() {
        return false;
    }
    let Ok(metadata) = std::fs::symlink_metadata(directory.join(path)) else { return false };
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let executable = {
        let _ = metadata;
        false
    };
    executable != (entry.mode == 0o100755)
}

/// The mode of `path` in HEAD's tree (0 when it is not there).
fn head_mode(tree: &Option<git2::Tree<'_>>, path: &str, staged: &crate::native_rows::Staged) -> u32 {
    if let Some(mode) = staged.old_mode {
        return mode;
    }
    tree.as_ref().and_then(|tree| tree.get_path(Path::new(path)).ok()).map_or(0, |entry| entry.filemode() as u32)
}

/// Git's rename limit for the status (`diff.renameLimit` sets it).
const STATUS_RENAME_LIMIT: usize = 1000;

/// The blobs of a repository, for `pair_renames`.
struct RepositoryBlobs<'a> {
    repo: &'a Repository,
    rule: &'a dyn Fn(&str) -> Result<ContentRule, Decline>,
    stop: &'a dyn Fn() -> bool,
    /// The first blob that could not be read, for a caller that names it.
    unreadable: RefCell<Option<String>>,
    /// The folder of the loose objects, with a separator at its end.
    objects: OsString,
    /// Small blobs that were read when only their size was asked for, and how many more bytes may be kept.
    kept: RefCell<HashMap<Oid, git2::Blob<'a>>>,
    room: Cell<usize>,
    /// For a comparison that only shows something: contents are not looked at beside their names, as Git does not
    /// look when it pairs renames for `git log`.
    unchecked: bool,
}

/// A loose object whose file is no larger than this is read whole when its size is asked for: to open the file a second
/// time for the content costs more than most small files take to compare.
const SMALL_LOOSE_FILE: u64 = 64 << 10;

/// How many bytes of small blobs are kept from the question for their size to the comparison.
const KEPT_BLOBS: usize = 16 << 20;

impl<'a> RepositoryBlobs<'a> {
    fn new(
        repo: &'a Repository,
        rule: &'a dyn Fn(&str) -> Result<ContentRule, Decline>,
        stop: &'a dyn Fn() -> bool,
    ) -> RepositoryBlobs<'a> {
        RepositoryBlobs {
            repo,
            rule,
            stop,
            unreadable: RefCell::default(),
            objects: repo.commondir().join("objects").join("").into_os_string(),
            kept: RefCell::default(),
            room: Cell::new(KEPT_BLOBS),
            unchecked: false,
        }
    }

    /// Whether `id` is a loose object in a small file. One in a pack is not (there the size alone is cheap), nor is one in
    /// another repository's object folder.
    fn is_small_and_loose(&self, id: Oid) -> bool {
        let name = id.to_string();
        let mut file = OsString::with_capacity(self.objects.len() + name.len() + 1);
        for part in [self.objects.as_os_str(), name[..2].as_ref(), "/".as_ref(), name[2..].as_ref()] {
            file.push(part);
        }
        std::fs::metadata(file).is_ok_and(|file| file.len() <= SMALL_LOOSE_FILE)
    }

    fn failed(&self, id: Oid, error: git2::Error) -> Decline {
        let said = format!("the blob {id} could not be read: {}", error.message());
        self.unreadable.borrow_mut().get_or_insert(said.clone());
        Decline::new(said)
    }
}

impl Files for RepositoryBlobs<'_> {
    fn size(&self, id: Oid) -> Result<u64, Decline> {
        if let Some(blob) = self.kept.borrow().get(&id) {
            return Ok(blob.size() as u64);
        }
        if !self.unchecked && self.room.get() > 0 && self.is_small_and_loose(id) {
            checkpoint(self.stop)?;
            let blob = self.repo.find_blob(id).map_err(|error| self.failed(id, error))?;
            let size = blob.size();
            // (the first one that does not fit ends it, so that no more than one is read in vain)
            let left = self.room.get().checked_sub(size);
            self.room.set(left.unwrap_or(0));
            if left.is_some() {
                self.kept.borrow_mut().insert(id, blob);
            }
            return Ok(size as u64);
        }
        let header = self.repo.odb().and_then(|odb| odb.read_header(id));
        header.map(|(size, _)| size as u64).map_err(|error| self.failed(id, error))
    }

    fn show(&self, id: Oid, look: &mut dyn FnMut(&[u8])) -> Result<(), Decline> {
        checkpoint(self.stop)?;
        if let Some(blob) = self.kept.borrow().get(&id) {
            look(blob.content());
            return Ok(());
        }
        if self.unchecked {
            let odb = self.repo.odb().map_err(|error| self.failed(id, error))?;
            let object = odb.read_unchecked(id).map_err(|error| self.failed(id, error))?;
            if object.kind() != git2::ObjectType::Blob {
                return Err(self.failed(id, git2::Error::from_str("the object is of another kind")));
            }
            look(object.data());
            return Ok(());
        }
        look(self.repo.find_blob(id).map_err(|error| self.failed(id, error))?.content());
        Ok(())
    }

    fn content_rule(&self, path: &str) -> Result<ContentRule, Decline> {
        (self.rule)(path)
    }
}

/// The diff drivers of `config`, read when the first file needs them.
fn drivers_once<'a>(drivers: &'a OnceCell<DiffDrivers>, config: &git2::Config) -> Result<&'a DiffDrivers, Decline> {
    if let Some(drivers) = drivers.get() {
        return Ok(drivers);
    }
    let read = DiffDrivers::of(config)?;
    Ok(drivers.get_or_init(|| read))
}

fn plain_change(path: &str) -> Change {
    Change {
        path: path.to_string(),
        old_path: None,
        index_code: '.',
        worktree_code: '.',
        is_untracked: false,
        is_unmerged: false,
        is_submodule: false,
        changed_inside: false,
        commit_moved: false,
        head_object: None,
        index_object: None,
    }
}

/// How the status shows a file that was moved in the index.
enum Renames {
    Paired { copies: bool },
    Apart,
}

/// `status.renames`, else `diff.renames`, else paired. The settings are a boolean or the word `copies` (or `copy`); any
/// other word is refused by name, as in Git, and `diff.renames` is not looked at when the first one is there.
fn renames_wanted(config: &git2::Config) -> crate::config_value::Read<Renames> {
    for name in ["status.renames", "diff.renames"] {
        let Some(setting) = crate::config_value::setting(config, name)? else { continue };
        let word = setting.value.as_deref().unwrap_or_default();
        if [&b"copies"[..], b"copy"].iter().any(|copies| word.eq_ignore_ascii_case(copies)) {
            return Ok(Renames::Paired { copies: true });
        }
        return Ok(if setting.flag()? { Renames::Paired { copies: false } } else { Renames::Apart });
    }
    Ok(Renames::Paired { copies: false })
}

/// Whether `rule`, the submodule's `ignore` setting, leaves out all that changed in it. False when that cannot be read: the row
/// is shown then.
fn leaves_out_what_changed(repo: &Repository, path: &str, rule: Ignore) -> bool {
    use git2::SubmoduleStatus as S;
    let rule = match rule {
        Ignore::None => return false,
        Ignore::All => return true,
        Ignore::Dirty => git2::SubmoduleIgnore::Dirty,
        Ignore::Untracked => git2::SubmoduleIgnore::Untracked,
    };
    let shown = S::WD_MODIFIED | S::WD_INDEX_MODIFIED | S::WD_WD_MODIFIED | S::WD_UNTRACKED;
    repo.submodule_status(path, rule).is_ok_and(|found| !found.intersects(shown))
}

/// The porcelain v2 fields of a submodule record: what changed inside it and the commits HEAD and the index record.
#[allow(clippy::too_many_arguments)]
fn describe_submodule(
    repo: &Repository,
    config: &git2::Config,
    path: &str,
    state: git2::Status,
    leave_content: bool,
    rule: Ignore,
    change: &mut Change,
    head_tree: Option<&git2::Tree<'_>>,
    index: Option<&IndexFile>,
    notes: &mut Vec<String>,
) -> Result<bool, Decline> {
    #[cfg(test)]
    DESCRIBED.set(DESCRIBED.get() + 1);
    let submodule = repo
        .find_submodule(path)
        .or_decline("a submodule is not declared in .gitmodules, so its state is Git's to read")?;
    // An ignore rule (`diff.ignoreSubmodules`, `submodule.<name>.ignore`, `ignore=` in .gitmodules) is not applied here:
    // the row is shown with everything that changed in or about the submodule, and the status says so. (`rule`: libgit2 reads
    // `.gitmodules` on the disk only, the rule can stand in the index or in the last commit.)
    let ruled = config_sets_submodule_ignore(config)
        || rule != Ignore::None
        || !matches!(submodule.ignore_rule(), git2::SubmoduleIgnore::Unspecified | git2::SubmoduleIgnore::None);
    if ruled {
        notes.push(format!(
            "{path}: a submodule ignore setting is set; its row is listed in full, where Git may leave parts of it out"
        ));
    }
    let name = submodule.name().or_decline("a submodule's name is not text")?;
    let found = match repo.submodule_status(name, git2::SubmoduleIgnore::None) {
        Err(error) if error.is_match_limit() => return Ok(false),
        found => found.or_decline("a submodule's state cannot be read")?,
    };
    use git2::SubmoduleStatus as S;
    change.is_submodule = true;
    change.commit_moved = found.contains(S::WD_MODIFIED);
    change.changed_inside =
        !leave_content && found.intersects(S::WD_INDEX_MODIFIED | S::WD_WD_MODIFIED | S::WD_UNTRACKED);
    let not_there = git2::Status::WT_DELETED | git2::Status::WT_TYPECHANGE;
    if leave_content && !change.commit_moved && !state.intersects(not_there) {
        // libgit2 flags a dirty submodule as modified; with its content left out only a moved commit is a change
        change.worktree_code = '.';
    }
    if change.worktree_code == '.' && (change.commit_moved || change.changed_inside) {
        change.worktree_code = 'M';
    }
    if state.contains(git2::Status::WT_DELETED) {
        change.worktree_code = 'D';
    }
    let object = |id: Option<Oid>| id.filter(|id| !id.is_zero()).map(|id| id.to_string());
    let in_head = head_tree
        .and_then(|tree| tree.get_path(Path::new(path)).ok())
        .filter(|entry| entry.filemode() == 0o160000)
        .map(|entry| entry.id());
    let in_index = index
        .and_then(|index| Some((index, index.find(path)?)))
        .filter(|(_, entry)| entry.mode == 0o160000)
        .and_then(|(index, entry)| index.oid(entry).ok());
    change.head_object = object(in_head);
    change.index_object = object(in_index);
    Ok(true)
}

/// C#: `WorkspaceChange`: None when the entry is anything but an add, modify, delete, rename, type change or
/// untracked file.
fn workspace_change(path: &str, state: git2::Status) -> Option<Change> {
    use git2::Status as S;
    if state == S::WT_NEW {
        let mut change = plain_change(path);
        change.index_code = '?';
        change.worktree_code = '?';
        change.is_untracked = true;
        return Some(change);
    }
    let index_changes = S::INDEX_NEW | S::INDEX_MODIFIED | S::INDEX_DELETED | S::INDEX_RENAMED | S::INDEX_TYPECHANGE;
    let working_changes = S::WT_MODIFIED | S::WT_DELETED | S::WT_TYPECHANGE;
    if state.is_empty() || !(state & !(index_changes | working_changes)).is_empty() {
        return None;
    }
    // libgit2 flags a rename that also changed content as renamed and modified; Git's record is a rename.
    let mut index_state = state & index_changes;
    if index_state.contains(S::INDEX_RENAMED) {
        index_state = S::INDEX_RENAMED;
    }
    let index = match index_state {
        s if s == S::INDEX_NEW => 'A',
        s if s == S::INDEX_MODIFIED => 'M',
        s if s == S::INDEX_DELETED => 'D',
        s if s == S::INDEX_RENAMED => 'R',
        s if s == S::INDEX_TYPECHANGE => 'T',
        s if s.is_empty() => '.',
        _ => return None,
    };
    let working = match state & working_changes {
        s if s == S::WT_MODIFIED => 'M',
        s if s == S::WT_DELETED => 'D',
        s if s == S::WT_TYPECHANGE => 'T',
        s if s.is_empty() => '.',
        _ => return None,
    };
    let mut change = plain_change(path);
    change.index_code = index;
    change.worktree_code = working;
    Some(change)
}

/// Settings that change what Git's status shows and that libgit2 does not read the same way.
fn status_settings_supported(config: &git2::Config) -> Result<(), Decline> {
    // A sparse checkout reads as it is: the files outside it are skip-worktree entries, which the status leaves
    // alone as Git does (a sparse index is refused where the index is read). `core.ignoreStat`, `core.trustCtime`
    // and `core.checkStat` only change how Git trusts file times, never which files differ.
    if config_bool(config, "core.splitindex") == Some(true) {
        return Err(Decline::new(
            "core.splitIndex is on, so that Git writes the index, its list of what is staged, in two files. In a terminal, \
             `git config core.splitIndex false` and then `git update-index --no-split-index` make it one file. What is staged \
             stays as it is",
        ));
    }
    // A configured filter only matters for a path an attribute sends through it (see `status_attributes_problem`).
    match config_value::first(config, |_| None::<()>) {
        Ok(_) => Ok(()),
        Err(_) => Err(Decline::new("the filter settings cannot be read")),
    }
}

fn notes_sorted(mut notes: Vec<String>) -> Vec<String> {
    notes.sort();
    notes.dedup();
    notes
}

fn unread_sorted(mut unread: Vec<UnreadPath>) -> Vec<UnreadPath> {
    unread.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    unread.dedup_by(|a, b| a.path == b.path);
    unread
}

pub(crate) const NOT_TEXT: &str = "its name is not valid text";

/// What single index entries ask of the status: files it leaves out (with the reason), and files whose working copy Git
/// does not look at. Any other entry of the index is read as it is.
#[derive(Default, Clone)]
struct IndexExceptions {
    /// Left out of the changes and named in `RepositoryStatus::unread`.
    unread: Vec<UnreadPath>,
    /// Assume-unchanged and skip-worktree entries: Git trusts the index and does not compare their working files.
    unchecked: Unchecked,
    /// The submodules outside a sparse checkout that are there all the same, with what the look at the place alone tells.
    /// libgit2 has no word on them; Git compares them like those inside.
    submodules_there: HashMap<String, git2::Status>,
    /// Where the answer differs from Git's on purpose (see `RepositoryStatus::notes`).
    notes: Vec<String>,
}

/// Entries of an index by their places, in the order of their paths, and each path once. A sparse checkout can have a hundred thousand, and copies of
/// their names took a third of a status. Shared: the exceptions are copied before each comparison.
#[derive(Default, Clone)]
struct Unchecked(Arc<Vec<u32>>);

impl Unchecked {
    fn new(index: &IndexFile, mut places: Vec<u32>) -> Unchecked {
        let path = |place: &u32| index.entries[*place as usize].path.as_bytes();
        // (Git writes them in order; a file of another program need not be. A file in conflict has up to three entries)
        if !places.is_sorted_by(|a, b| path(a) < path(b)) {
            places.sort_by(|a, b| path(a).cmp(path(b)));
            places.dedup_by(|a, b| path(a) == path(b));
        }
        Unchecked(places.into())
    }

    /// `index`: the one that they are places of.
    fn contains(&self, index: Option<&IndexFile>, path: &str) -> bool {
        let of = |index: &IndexFile, place: u32| index.entries[place as usize].path.as_bytes().cmp(path.as_bytes());
        index.is_some_and(|index| self.0.binary_search_by(|place| of(index, *place)).is_ok())
    }

    fn paths<'i>(&self, index: &'i IndexFile) -> impl Iterator<Item = &'i String> {
        self.0.iter().map(|place| &index.entries[*place as usize].path)
    }
}

/// The reason of a file that has the skip-worktree bit in a sparse checkout and is there all the same. (A write takes the bit
/// off it under the lock and compares the file then: `sparse::clear_present`.)
pub(crate) const OUTSIDE_AND_THERE: &str = "it is outside the sparse checkout but present in the working folder";

/// An index entry Git's status treats in a way only its own code reproduces, with the reason. A refusal covers the
/// file it concerns, never the whole status (a refused status leaves the user no Changes list, and a wrong row is
/// acted on by "Stage all").
///
/// `sparse_present` is the folder to look in when a sparse checkout is on: Git clears the skip-worktree bit of an entry
/// whose file is there and then compares it like any other. `files`: such a file is named as unread (a submodule never is).
fn index_exceptions(
    index: &IndexFile,
    ignore_case: bool,
    sparse_present: Option<&Path>,
    files: bool,
) -> IndexExceptions {
    let mut found = IndexExceptions::default();
    if ignore_case {
        // Two tracked names that differ only in capitals are one file where the file system ignores case: Git's status
        // reads the one working file for both, libgit2 for neither of them alike. (Names that differ in the capital of a
        // letter beyond ASCII are two to Git and to our walk, and each finds the file: `native_rows::Folders`.) A conflict is in
        // the index and no question to the file: it keeps its row, and only the other name is one that cannot be told.
        let mut names = HashSet::new();
        for entry in index.in_several_capitals() {
            // (a name counts by its first entry)
            if names.insert(entry.path.as_str()) && entry.stage == 0 {
                found.unread.push(UnreadPath {
                    path: entry.path.clone(),
                    reason: "another tracked name differs from it only in capitals, which this file system reads as one file"
                        .to_string(),
                });
            }
        }
    }
    let mut folders = sparse_present.map(crate::native_stale::Folders::new);
    let is_named =
        |path: &str| sparse_present.is_some_and(|folder| std::fs::symlink_metadata(folder.join(path)).is_ok());
    let mut unchecked: Vec<u32> = Vec::new();
    // (an index has room for fewer entries than a u32 counts)
    for (place, entry) in (0..).zip(&index.entries) {
        let reason = if entry.invalid_text {
            Some(NOT_TEXT.to_string())
        } else if entry.intent_to_add {
            Some("it is intent-to-add (git add -N)".to_string())
        } else if entry.stage != 0 && entry.mode == 0o160000 {
            Some("it is an unmerged submodule".to_string())
        } else {
            match entry.mode {
                // With `core.symlinks` off, Git and libgit2 both read a link as a file holding its target.
                0o100644 | 0o100755 | 0o160000 | 0o120000 => None,
                other => Some(format!("its mode {other:o} is not a file, link or submodule")),
            }
        };
        if let Some(reason) = reason {
            found.unread.push(UnreadPath { path: entry.path.clone(), reason });
        } else if entry.skip_worktree
            && entry.mode == 0o160000
            && !entry.assume_valid
            && folders.as_mut().is_some_and(|folders| folders.may_hold(&entry.path))
            && let Some(stands) = sparse_present.map(|folder| SubmoduleFolder::look(folder, &entry.path))
        {
            let state = match stands {
                Ok(Stands::Folder) => git2::Status::WT_MODIFIED, // (or not: `describe_submodule` asks it)
                Ok(Stands::File | Stands::Link) => git2::Status::WT_TYPECHANGE,
                // (Git asks for the name through the link, and then takes what it found there for no part of the checkout)
                Ok(Stands::BehindALink) if is_named(&entry.path) => git2::Status::WT_DELETED,
                Ok(Stands::Nothing | Stands::BehindALink) => {
                    unchecked.push(place);
                    continue;
                }
                Err(error) => {
                    let reason = format!("it cannot be looked at ({error:#})");
                    found.unread.push(UnreadPath { path: entry.path.clone(), reason });
                    continue;
                }
            };
            found.submodules_there.insert(entry.path.clone(), state);
        } else if entry.skip_worktree
            && files
            && entry.mode != 0o160000
            && folders.as_mut().is_some_and(|folders| folders.may_hold(&entry.path))
            && is_named(&entry.path)
        {
            // Git compares a file that is there like any other; libgit2 does not look at skip-worktree entries.
            found.unread.push(UnreadPath { path: entry.path.clone(), reason: OUTSIDE_AND_THERE.to_string() });
        } else if entry.assume_valid || entry.skip_worktree {
            unchecked.push(place);
        }
    }
    found.unchecked = Unchecked::new(index, unchecked);
    found
}

// ---------------------------------------------------------------------------------------------------------------
// Commit reads (GitRepository.CommitRead.cs)

/// Where commit, object and reference reads open libgit2: the common directory of a linked worktree (a handle on the
/// worktree lacks the repository configuration), otherwise the checkout or Git directory.
pub(crate) fn object_directory(location: &RepositoryLocation) -> PathBuf {
    if same_path(&location.common_directory, &location.git_directory) {
        location.command_directory().clone()
    } else {
        location.common_directory.clone()
    }
}

pub(crate) fn can_read_commit_objects(repo: &Repository, location: &RepositoryLocation) -> bool {
    can_read_objects(repo, location, false)
}

/// As `can_read_commit_objects`; a shallow repository is allowed where only the commits that exist are walked: the
/// history ends at the boundary, as Git's does.
pub(crate) fn can_read_objects(repo: &Repository, location: &RepositoryLocation, allow_shallow: bool) -> bool {
    objects_or_why(repo, location, allow_shallow).is_ok()
}

/// [`can_read_objects`], with the reason in the error when it is that the references cannot be read.
pub(crate) fn objects_or_why(
    repo: &Repository,
    location: &RepositoryLocation,
    allow_shallow: bool,
) -> std::result::Result<(), Option<String>> {
    let at_git_directory = same_path(repo.path(), &location.git_directory) && repo.is_bare() == location.is_bare;
    let at_common = same_path(repo.path(), &location.common_directory)
        && !same_path(&location.common_directory, &location.git_directory);
    let is_plain = (at_git_directory || at_common)
        && (allow_shallow || !repo.is_shallow())
        && !location.common_directory.join("info").join("grafts").exists();
    if !is_plain {
        return Err(None);
    }
    match crate::ref_store::why_replaced(repo, "") {
        Some(why) => Err(Some(why).filter(|why| !why.is_empty())),
        None => Ok(()),
    }
}

/// How `%aI` prints UTC for this Git: `Some(true)` is `Z` (Git 2.46 and later), `Some(false)` is `+00:00` (before
/// 2.44), None is Git 2.44-2.45, where it differs by case (the caller asks Git). The built-in engine has no Git to
/// ask: its dates are the 2.46 format by contract (`Z`), and it never reads a version.
pub(crate) fn date_zulu(git: &Git) -> Option<Option<bool>> {
    if git.is_native() {
        return Some(Some(true));
    }
    let version = git.version()?;
    Some(if version >= (2, 46, 0) {
        Some(true)
    } else if version < (2, 44, 0) {
        Some(false)
    } else {
        None
    })
}

/// `%aI`: ISO 8601 with the author's offset. Git prints UTC as `Z` from 2.46 and as `+00:00` up to 2.43.
pub(crate) fn iso_date(seconds: i64, offset_minutes: i32, zulu: bool) -> String {
    let local = seconds + offset_minutes as i64 * 60;
    let days = local.div_euclid(86_400);
    let second_of_day = local.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 { month_part + 3 } else { month_part - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let zone = if zulu && offset_minutes == 0 {
        "Z".to_string()
    } else {
        let sign = if offset_minutes < 0 { '-' } else { '+' };
        format!("{sign}{:02}:{:02}", offset_minutes.abs() / 60, offset_minutes.abs() % 60)
    };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{zone}",
        second_of_day / 3600,
        second_of_day % 3600 / 60,
        second_of_day % 60
    )
}

/// The subject of a message as `%s` prints it: skip blank lines, then join the lines of the first paragraph with one
/// space, each without trailing white space (C#: `GitSubject`).
pub(crate) fn git_subject(message: &str) -> String {
    const WHITESPACE: [char; 5] = [' ', '\t', '\r', '\u{b}', '\u{c}'];
    let lines: Vec<&str> = message.split('\n').collect();
    let mut index = 0;
    while index < lines.len() && lines[index].trim_matches(&WHITESPACE[..]).is_empty() {
        index += 1;
    }
    let mut subject = String::new();
    for line in &lines[index.min(lines.len())..] {
        let line = line.trim_end_matches(&WHITESPACE[..]);
        if line.is_empty() {
            break;
        }
        if !subject.is_empty() {
            subject.push(' ');
        }
        subject.push_str(line);
    }
    subject
}

/// The character sets a commit's `encoding` header can name that History converts, as `git log --encoding=UTF-8` does.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Charset {
    Utf8,
    Latin1,
    Windows1252,
}

pub(crate) fn charset_of(commit: &git2::Commit) -> Option<Charset> {
    charset_named(commit.message_encoding().ok()?.unwrap_or_default())
}

/// The character set that an `encoding` header names; empty where there is none.
pub(crate) fn charset_named(name: &str) -> Option<Charset> {
    match name.to_ascii_lowercase().as_str() {
        "" | "utf-8" | "utf8" => Some(Charset::Utf8),
        "iso-8859-1" | "iso8859-1" | "iso_8859-1" | "latin1" | "latin-1" | "l1" => Some(Charset::Latin1),
        "windows-1252" | "cp1252" => Some(Charset::Windows1252),
        _ => None,
    }
}

/// What the subject of a commit in the character set `name` says where that is not converted.
pub(crate) fn not_converted(name: &str) -> String {
    format!("[message in {name}, which this version cannot convert: shown with replacement characters]")
}

/// Windows-1252 for the bytes 0x80 to 0x9F (the rest is Latin-1); 0 where the character set has none.
const WINDOWS_1252_HIGH: [u16; 32] = [
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0, 0x017D, 0, 0,
    0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
];

/// `bytes` as UTF-8 text. A message with no header, or one that says UTF-8, is shown as it is (invalid bytes as
/// U+FFFD, which is how Git's output reaches the app); None where Git's conversion would fail (a byte the character
/// set does not define: Git then shows the text unconverted, which this does not guess).
pub(crate) fn decode_text(charset: Charset, bytes: &[u8]) -> Option<String> {
    match charset {
        Charset::Utf8 => Some(String::from_utf8_lossy(bytes).into_owned()),
        Charset::Latin1 => Some(bytes.iter().map(|&byte| char::from(byte)).collect()),
        Charset::Windows1252 => bytes
            .iter()
            .map(|&byte| match byte {
                0x80..=0x9F => {
                    char::from_u32(u32::from(WINDOWS_1252_HIGH[usize::from(byte - 0x80)])).filter(|c| *c != '\0')
                }
                _ => Some(char::from(byte)),
            })
            .collect(),
    }
}

/// The author's name and the message of a commit, as UTF-8 (`git log --encoding=UTF-8`). None for a character set
/// this does not convert.
pub(crate) fn commit_texts(commit: &git2::Commit) -> Option<(String, String)> {
    let charset = charset_of(commit)?;
    Some((decode_text(charset, commit.author().name_bytes())?, decode_text(charset, commit.message_bytes())?))
}

/// What a History row shows of a commit whose character set cannot be converted here (Git converts with iconv): the
/// text as it is, bytes that are not UTF-8 as U+FFFD, and a note on the subject saying so. One such commit must not
/// refuse the whole page. Searching the messages stays strict (`commit_texts`): a match on text that is not
/// converted could differ from Git's.
fn commit_texts_shown(commit: &git2::Commit) -> Option<(String, String)> {
    if let Some(texts) = commit_texts(commit) {
        return Some(texts);
    }
    let name = match commit.message_encoding() {
        Ok(Some(name)) => name.to_string(),
        _ => "an unknown character set".to_string(),
    };
    let lossy = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let message = lossy(commit.message_bytes());
    let subject = git_subject(&message);
    Some((lossy(commit.author().name_bytes()), format!("{subject} {}", not_converted(&name))))
}

/// The commit IDs of History in Git's default order (no limiting options): pop the newest commit from a
/// list sorted by committer date, where a parent is inserted after every queued commit with the same or a newer date;
/// parents are queued once. Returns the `wanted` IDs after the first `skip` that `keep` (a test of the message)
/// accepts, fewer when the history ends; `within` limits the walk to a set of commits (the commits of a range). None
/// where the answer cannot be given (a message that is not UTF-8 when `keep` needs it).
pub(crate) fn walk_order(
    repo: &Repository,
    first: Oid,
    within: Option<&IdSet>,
    skip: usize,
    wanted: usize,
    keep: Option<&dyn Fn(&str) -> bool>,
) -> Option<Vec<Oid>> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    if within.is_some_and(|set| !set.contains(&first)) {
        return Some(Vec::new());
    }
    // Newest committer date first; among equal dates the one queued first.
    let mut queue: BinaryHeap<(i64, Reverse<u64>, Oid)> = BinaryHeap::new();
    let mut sequence = 0u64;
    let mut seen = IdSet::new();
    seen.insert(first);
    queue.push((repo.find_commit(first).ok()?.committer().when().seconds(), Reverse(sequence), first));
    let mut matched = 0usize;
    let mut found: Vec<Oid> = Vec::with_capacity(wanted.min(1024));
    while let Some((_, _, id)) = queue.pop() {
        let current = repo.find_commit(id).ok()?;
        let accepted = match keep {
            Some(keep) => keep(&commit_texts(&current)?.1),
            None => true,
        };
        if accepted {
            if matched >= skip {
                found.push(id);
                if found.len() >= wanted {
                    break;
                }
            }
            matched += 1;
        }
        for id in current.parent_ids() {
            if within.is_some_and(|set| !set.contains(&id)) {
                continue;
            }
            if seen.insert(id) {
                // (one that is missing is no end of the history: Git stops with an error. A shallow boundary has no parents)
                let parent = repo.find_commit(id).ok()?;
                sequence += 1;
                queue.push((parent.committer().when().seconds(), Reverse(sequence), id));
            }
        }
    }
    Some(found)
}

/// A commit as History lists it. None where Git would print it differently from this read: a message in another
/// encoding, or an author at UTC with a Git that prints `+00:00` where this prints `Z`.
pub(crate) fn commit_record(repo: &Repository, id: Oid, zulu: Option<bool>) -> Option<Commit> {
    let current = repo.find_commit(id).ok()?;
    let author = current.author();
    let when = author.when();
    if zulu.is_none() && when.offset_minutes() == 0 {
        return None;
    }
    let (name, message) = commit_texts_shown(&current)?;
    Some(Commit {
        id: id.to_string(),
        parents: current.parent_ids().map(|p| p.to_string()).collect(),
        author: name,
        date: iso_date(when.seconds(), when.offset_minutes(), zulu == Some(true)),
        subject: git_subject(&message),
    })
}

/// A handle for reading commits, or an error where Git could answer differently (a replaced or grafted commit;
/// `log.showSignature` does not matter: the reads never ask for signatures), with the reason when the references cannot
/// be read. A shallow repository's history ends at its boundary, as Git's does.
pub(crate) fn commit_reader<'a>(
    git: &'a Git,
    location: &RepositoryLocation,
) -> std::result::Result<(Lease<'a>, Option<bool>), Option<String>> {
    git.standard_attribute_files().ok_or(None)?;
    let zulu = date_zulu(git).ok_or(None)?;
    let lease = git.engine().open(git, &object_directory(location), location).ok_or(None)?;
    objects_or_why(lease.repository(), location, true)?;
    Ok((lease, zulu))
}

/// One page of History from `tip`: the `wanted` commits after the first `skip` that `keep` accepts (all when None).
pub(crate) fn try_read_history(
    git: &Git,
    location: &RepositoryLocation,
    tip: &str,
    skip: usize,
    wanted: usize,
    keep: Option<&dyn Fn(&str) -> bool>,
) -> std::result::Result<Vec<Commit>, Option<String>> {
    let (lease, zulu) = commit_reader(git, location)?;
    let repo = lease.repository();
    let read = || -> Option<Vec<Commit>> {
        let first = id_in(repo, tip)?;
        repo.find_commit(first).ok()?;
        walk_order(repo, first, None, skip, wanted, keep)?.into_iter().map(|id| commit_record(repo, id, zulu)).collect()
    };
    read().ok_or(None)
}

/// What a range excludes: the commits of one commit, or of every remote-tracking branch (`--not --remotes`).
pub(crate) enum RangeExclude<'a> {
    Commit(&'a str),
    Remotes,
}

/// The id written as `text`, in the length the repository has. None for anything else, a shorter id too.
fn id_in(repo: &Repository, text: &str) -> Option<Oid> {
    Format::of(repo).ok()?.parse(text).ok()
}

/// The commits that every remote-tracking branch leads to (what `--remotes` names), as `git rev-list` takes them. As with
/// Git, one that is broken or leads to an object that is not there is an error: what only it has would be taken for
/// something that only this repository has. Also a folder of them that cannot be opened, which Git passes over.
pub(crate) fn remote_tips(repo: &Repository) -> Option<anyhow::Result<Vec<Oid>>> {
    let fatal = |why: String| Some(Err(crate::process::git_error(format!("fatal: {why}"), 128)));
    crate::ref_store::packed_order::check(repo.commondir()).ok()?;
    let mut found = match crate::ref_store::all_below(repo, &["refs/remotes/"])? {
        Ok(found) => found,
        Err(why) => return fatal(why),
    };
    // (the first by name is the one that is told, whatever the disk lists first)
    found.sort_by(|one, other| one.0.cmp(&other.0));
    let mut tips = Vec::new();
    let mut seen = IdSet::new();
    for (name, target) in found {
        let target = match target {
            Some(target) => target,
            // (Git skips a symbolic `origin/HEAD` whose branch is gone)
            None => match repo.find_reference(&name).and_then(|reference| reference.resolve()) {
                Ok(resolved) => resolved.target()?,
                Err(_) => continue,
            },
        };
        if !seen.insert(target) {
            continue;
        }
        match repo.find_object(target, None) {
            Ok(object) => tips.push(object.peel_to_commit().ok()?.id()),
            Err(error) => return fatal(format!("bad object {name}: {}", crate::config_value::said(&error))),
        }
    }
    Some(Ok(tips))
}

/// An answer about history. With the built-in engine a commit that cannot be read is the answer's error, which names it; a
/// command Git is asked instead (None).
fn answer<T>(git: &Git, found: anyhow::Result<T>) -> anyhow::Result<Option<T>> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(error) if git.is_native() || error.is::<Cancelled>() => Err(error),
        Err(_) => Ok(None),
    }
}

/// `git rev-list <include> --not <exclude>`: how many, and the first `limit` in Git's order.
fn read_range(
    repo: &Repository,
    include: Oid,
    exclude: &RangeExclude,
    limit: usize,
    cancel: &Cancel,
) -> Option<anyhow::Result<Range>> {
    let others = match exclude {
        RangeExclude::Commit(id) => vec![id_in(repo, id)?],
        RangeExclude::Remotes => match remote_tips(repo)? {
            Ok(tips) => tips,
            Err(error) => return Some(Err(error)),
        },
    };
    Some(Ancestry::open(repo, cancel).and_then(|mut walk| walk.range(include, &others, limit)))
}

/// A handle for a question about history that shows no commit's text. None where Git could answer differently.
pub(crate) fn history_reader<'a>(git: &'a Git, location: &RepositoryLocation) -> Option<Lease<'a>> {
    git.standard_attribute_files()?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    can_read_objects(lease.repository(), location, true).then_some(lease)
}

/// A range for the sync card: the first `limit` commits in log order, and the exact number of commits.
pub(crate) fn try_read_range(
    git: &Git,
    location: &RepositoryLocation,
    include: &str,
    exclude: RangeExclude,
    limit: usize,
    cancel: &Cancel,
) -> anyhow::Result<Option<(Vec<Commit>, usize)>> {
    let Ok((lease, zulu)) = commit_reader(git, location) else { return Ok(None) };
    let repo = lease.repository();
    let Some(range) = id_in(repo, include).and_then(|first| read_range(repo, first, &exclude, limit, cancel)) else {
        return Ok(None);
    };
    let Some(range) = answer(git, range)? else { return Ok(None) };
    let commits: Option<Vec<Commit>> = range.ids.into_iter().map(|id| commit_record(repo, id, zulu)).collect();
    if range.heavy {
        lease.discard();
    }
    Ok(commits.map(|commits| (commits, range.total)))
}

/// The `take` commits after the first `skip` of `git log <without>..<tip>`; only those are read whole.
pub(crate) fn try_read_range_page(
    git: &Git,
    location: &RepositoryLocation,
    tip: &str,
    without: &str,
    skip: usize,
    take: usize,
    cancel: &Cancel,
) -> anyhow::Result<Option<Vec<Commit>>> {
    let Ok((lease, zulu)) = commit_reader(git, location) else { return Ok(None) };
    let repo = lease.repository();
    let exclude = RangeExclude::Commit(without);
    let limit = skip.saturating_add(take);
    let Some(range) = id_in(repo, tip).and_then(|first| read_range(repo, first, &exclude, limit, cancel)) else {
        return Ok(None);
    };
    let Some(range) = answer(git, range)? else { return Ok(None) };
    let commits = range.ids.into_iter().skip(skip).map(|id| commit_record(repo, id, zulu)).collect();
    if range.heavy {
        lease.discard();
    }
    Ok(commits)
}

/// `git rev-list --max-count=<limit + 1> <upstream>..<head>`: the IDs, newest first.
pub(crate) fn try_range_ids(
    git: &Git,
    location: &RepositoryLocation,
    head: &str,
    upstream: &str,
    limit: usize,
    cancel: &Cancel,
) -> anyhow::Result<Option<Vec<String>>> {
    let Some(lease) = history_reader(git, location) else { return Ok(None) };
    let repo = lease.repository();
    let exclude = RangeExclude::Commit(upstream);
    let Some(range) = id_in(repo, head).and_then(|first| read_range(repo, first, &exclude, limit + 1, cancel)) else {
        return Ok(None);
    };
    let Some(range) = answer(git, range)? else { return Ok(None) };
    if range.heavy {
        lease.discard();
    }
    Ok(Some(range.ids.iter().map(Oid::to_string).collect()))
}

/// `git merge-base --is-ancestor <commit> <of>`; None where this read cannot answer.
pub(crate) fn try_is_ancestor(
    git: &Git,
    location: &RepositoryLocation,
    commit: &str,
    of: &str,
    cancel: &Cancel,
) -> anyhow::Result<Option<bool>> {
    let Some(lease) = history_reader(git, location) else { return Ok(None) };
    let repo = lease.repository();
    let (Some(commit), Some(of)) = (id_in(repo, commit), id_in(repo, of)) else { return Ok(None) };
    let found = Ancestry::open(repo, cancel)
        .and_then(|mut walk| walk.is_ancestor(commit, of).map(|found| (found, walk.is_heavy())));
    let Some((found, heavy)) = answer(git, found)? else { return Ok(None) };
    if heavy {
        lease.discard();
    }
    Ok(Some(found))
}

/// `git log --max-count=1 <tip> [--not --remotes]`: Some(None) when no commit qualifies.
pub(crate) fn try_pending_tip(
    git: &Git,
    location: &RepositoryLocation,
    tip: &str,
    local_only: bool,
    cancel: &Cancel,
) -> anyhow::Result<Option<Option<Commit>>> {
    let Ok((lease, zulu)) = commit_reader(git, location) else { return Ok(None) };
    let repo = lease.repository();
    let Some(first) = id_in(repo, tip) else { return Ok(None) };
    let mut heavy = false;
    let newest = if local_only {
        let Some(range) = read_range(repo, first, &RangeExclude::Remotes, 1, cancel) else { return Ok(None) };
        let Some(range) = answer(git, range)? else { return Ok(None) };
        heavy = range.heavy;
        range.ids.first().copied()
    } else {
        Some(first)
    };
    let answer = match newest {
        Some(id) => commit_record(repo, id, zulu).map(Some),
        None => Some(None),
    };
    if heavy {
        lease.discard();
    }
    Ok(answer)
}

/// `git rev-list --count <tip>`.
pub(crate) fn try_count_commits(
    git: &Git,
    location: &RepositoryLocation,
    tip: &str,
    cancel: &Cancel,
) -> anyhow::Result<Option<u64>> {
    let Some(lease) = history_reader(git, location) else { return Ok(None) };
    let repo = lease.repository();
    let Some(tip) = id_in(repo, tip) else { return Ok(None) };
    let found = Ancestry::open(repo, cancel).and_then(|mut walk| walk.count(tip).map(|count| (count, walk.is_heavy())));
    let Some((count, heavy)) = answer(git, found)? else { return Ok(None) };
    if heavy {
        lease.discard();
    }
    Ok(Some(count as u64))
}

/// The History search for a commit ID, in-process: what `git rev-parse --verify --quiet <search>^{commit}` followed by
/// `git log --max-count=1 <id>` returns, without starting either process (C#: `TryReadCommitById`). libgit2's
/// revparse resolves refs before abbreviated object names, as Git does. None (the caller uses Git) when the native
/// read is not provably the same (the guards of `try_read_recent_history`), when the name is ambiguous or when
/// nothing matches (Git then searches the messages).
pub(crate) fn try_read_commit_by_id(git: &Git, location: &RepositoryLocation, search: &str) -> Option<Commit> {
    git.standard_attribute_files()?;
    let zulu = date_zulu(git)?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    if !can_read_commit_objects(repo, location) {
        return None;
    }
    let commit = repo.revparse_single(&format!("{search}^{{commit}}")).ok()?.peel_to_commit().ok()?;
    let author = commit.author();
    let when = author.when();
    if zulu.is_none() && when.offset_minutes() == 0 {
        return None;
    }
    let (name, message) = commit_texts_shown(&commit)?;
    Some(Commit {
        id: commit.id().to_string(),
        parents: commit.parent_ids().map(|id| id.to_string()).collect(),
        author: name,
        date: iso_date(when.seconds(), when.offset_minutes(), zulu == Some(true)),
        subject: git_subject(&message),
    })
}

impl TreeDelta {
    /// The path as text.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.path).into_owned()
    }
}

/// One changed path of a comparison of two trees.
pub(crate) struct TreeDelta {
    pub status: Delta,
    /// The path's bytes (a name need not be text).
    pub path: Vec<u8>,
    pub old: Option<(Oid, u32)>,
    pub new: Option<(Oid, u32)>,
}

/// How many folders deep Git reads (`core.maxTreeDepth`'s default): a file under 2,048 folders is read, one under 2,049
/// stops Git with an error, and so it does this read. The limit is Git's default: a `core.maxTreeDepth` setting is not
/// read (a deeper limit is refused here; a lower one is not applied). libgit2 has the same number, `GIT_TREE_MAX_DEPTH`.
pub(crate) const MAX_TREE_DEPTH: usize = 2048;

/// Refuses a folder that lies `depth` folders below the root, when that is deeper than Git reads.
pub(crate) fn check_tree_depth(depth: usize) -> Result<(), String> {
    if depth > MAX_TREE_DEPTH {
        return Err(format!("exceeded maximum allowed tree depth ({MAX_TREE_DEPTH} folders)"));
    }
    Ok(())
}

/// The changed files between two trees (`before` None: an empty one), sorted by path, as libgit2's tree comparison with
/// type changes lists them, but opening only the folders whose tree id differs: a commit that touches one file of a
/// tree with a hundred thousand reads the trees on the way to it, not all of them. A name that is not text is shown with
/// the replacement character, as it was before (`TreeDelta::text`). Modes are read as Git reads them
/// (`a_mode_is_taken_as_git_takes_it`: a
/// regular file is 100644 or 100755, whatever bits an old Git stored). The folders are walked with a list of pending
/// pairs, not by recursion: a tree a thousand folders deep must not use the thread's stack (History runs on a pool thread
/// with 1 MiB). Err is what could not be read, named.
pub(crate) fn tree_deltas(
    repo: &Repository,
    before: Option<Oid>,
    after: Oid,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<TreeDelta>, String> {
    use std::collections::BTreeMap;
    type Entries = BTreeMap<Vec<u8>, (Oid, u32)>;
    const TREE: u32 = 0o040_000;
    const KIND: u32 = 0o170_000;
    fn entries(repo: &Repository, id: Option<Oid>) -> Result<Entries, String> {
        let mut out = Entries::new();
        let Some(id) = id else { return Ok(out) };
        let tree = repo.find_tree(id).map_err(|e| format!("the tree {id} could not be read: {}", e.message()))?;
        for entry in tree.iter() {
            out.insert(
                entry.name_bytes().to_vec(),
                (entry.id(), crate::file_mode::recorded(entry.filemode_raw() as u32)),
            );
        }
        Ok(out)
    }
    fn join(prefix: &[u8], name: &[u8]) -> Vec<u8> {
        if prefix.is_empty() { name.to_vec() } else { [prefix, b"/", name].concat() }
    }
    // pending pairs of folders: where they are, the old tree, the new tree, how deep
    struct Pair {
        prefix: Vec<u8>,
        old: Option<Oid>,
        new: Option<Oid>,
        depth: usize,
    }
    // a folder that exists on one side only: everything in it is added or deleted
    fn one_sided(
        pending: &mut Vec<Pair>,
        depth: usize,
        out: &mut Vec<TreeDelta>,
        path: Vec<u8>,
        (id, mode): (Oid, u32),
        added: bool,
    ) {
        if mode & KIND == TREE {
            let (old, new) = if added { (None, Some(id)) } else { (Some(id), None) };
            pending.push(Pair { prefix: path, old, new, depth: depth + 1 });
        } else {
            let status = if added { Delta::Added } else { Delta::Deleted };
            let (old, new) = if added { (None, Some((id, mode))) } else { (Some((id, mode)), None) };
            out.push(TreeDelta { status, path, old, new });
        }
    }
    let mut out: Vec<TreeDelta> = Vec::new();
    let mut pending: Vec<Pair> = Vec::new();
    if before != Some(after) {
        pending.push(Pair { prefix: Vec::new(), old: before, new: Some(after), depth: 0 });
    }
    while let Some(Pair { prefix, old, new, depth }) = pending.pop() {
        // (the caller knows why it stopped and says so in its own words)
        if stop() {
            return Err("the read was stopped".to_string());
        }
        check_tree_depth(depth).map_err(|error| format!("fatal: {error}"))?;
        let (before, after) = (entries(repo, old)?, entries(repo, new)?);
        for name in before.keys().chain(after.keys().filter(|name| !before.contains_key(*name))) {
            let path = join(&prefix, name);
            match (before.get(name).copied(), after.get(name).copied()) {
                (Some(a), Some(b)) => match (a.1 & KIND == TREE, b.1 & KIND == TREE) {
                    (true, true) => {
                        if a.0 != b.0 {
                            pending.push(Pair { prefix: path, old: Some(a.0), new: Some(b.0), depth: depth + 1 });
                        }
                    }
                    (false, false) => {
                        if a == b {
                            continue;
                        }
                        let status = if a.1 & KIND != b.1 & KIND { Delta::Typechange } else { Delta::Modified };
                        out.push(TreeDelta { status, path, old: Some(a), new: Some(b) });
                    }
                    _ => {
                        one_sided(&mut pending, depth, &mut out, path.clone(), a, false);
                        one_sided(&mut pending, depth, &mut out, path, b, true);
                    }
                },
                (Some(a), None) => one_sided(&mut pending, depth, &mut out, path, a, false),
                (None, Some(b)) => one_sided(&mut pending, depth, &mut out, path, b, true),
                (None, None) => {}
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Why [`can_read_objects`] says no, where the person can do something about it.
pub(crate) fn other_objects_in(git: &Git, location: &RepositoryLocation) -> Option<String> {
    if location.common_directory.join("info").join("grafts").exists() {
        return Some("the repository has grafted commits (info/grafts), which are not reproduced yet".into());
    }
    let lease = git.engine().open(git, &object_directory(location), location)?;
    let replaced = "the repository has replaced objects (git replace), which are not reproduced yet";
    crate::ref_store::why_replaced(lease.repository(), replaced)
}

/// Files changed by a commit, as `git diff --name-status -z -M -l500` (or `diff-tree --root -r` for a root commit)
/// lists them: a tree comparison with Git's rename detection (50 % similar, at most 500 candidates on a side),
/// type changes, and a submodule's pointer as a modified file (`hidden`: also one that a setting hides). With them the
/// submodules among the changes. None where Git's answer could differ: a rename pair that could go either way (the same
/// content on two added or two deleted files), more candidates than the rename limit, and the settings that change what a
/// diff shows.
pub(crate) fn try_list_commit_files(
    git: &Git,
    location: &RepositoryLocation,
    commit: &str,
    parent: Option<&str>,
    hidden: Hidden,
) -> Result<Option<(Vec<CommitFile>, Submodules)>, String> {
    let Some((lease, config)) = changes_reader(git, location) else { return Ok(None) };
    let repo = lease.repository();
    let commit_of = |name: &str| {
        let id = id_in(repo, name).ok_or_else(|| format!("{name} is not a commit id"))?;
        repo.find_commit(id).map_err(|e| format!("the commit {name} could not be read: {}", e.message()))
    };
    let after = commit_of(commit)?;
    let before = match parent {
        Some(parent) => Some(commit_of(parent)?.tree_id()),
        // (a first parent that is missing is an error, as in Git: the commit is no root)
        None => match after.parent_ids().next() {
            Some(id) => Some(commit_of(&id.to_string())?.tree_id()),
            None => None,
        },
    };
    let submodules = RefCell::new(Submodules::default());
    let leave_out = |deltas: &mut Vec<TreeDelta>| {
        submodules.replace(match hidden {
            Hidden::LeftOut => ignored_submodules::leave_out(git, location, &config, deltas)?,
            Hidden::Listed => ignored_submodules::among(git, location, &config, deltas)?,
        });
        Ok(())
    };
    let files = files_between(git, location, repo, &config, before, after.tree_id(), 500, &leave_out, &|| false)?;
    Ok(files.map(|files| (files, submodules.into_inner())))
}

/// A handle and the settings for a list of changed files. None where Git's list could differ: grafted or replaced
/// commits, and the settings that change what a diff shows.
pub(crate) fn changes_reader<'a>(git: &'a Git, location: &RepositoryLocation) -> Option<(Lease<'a>, git2::Config)> {
    git.standard_attribute_files()?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    let config = ignored_submodules::settings_of(git, location, repo)?;
    if !can_read_objects(repo, location, true) || config_has(&config, "diff.orderFile") {
        return None;
    }
    Some((lease, config))
}

/// The changed files between two trees with Git's rename detection, at most `limit` candidates on a side (0: no limit).
/// `leave_out` takes away the changes Git does not list, before renames are paired. None where Git's answer could
/// differ.
#[allow(clippy::too_many_arguments)]
pub(crate) fn files_between(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    config: &git2::Config,
    before: Option<Oid>,
    after: Oid,
    limit: usize,
    leave_out: &dyn Fn(&mut Vec<TreeDelta>) -> Result<(), String>,
    stop: &dyn Fn() -> bool,
) -> Result<Option<Vec<CommitFile>>, String> {
    // Only the folders that differ are opened (as Git's own tree comparison does): the files of a large tree that did
    // not change are never read.
    let mut deltas = tree_deltas(repo, before, after, stop)?;
    leave_out(&mut deltas)?;
    paired_files(git, location, repo, config, &deltas, limit, stop)
}

/// The list of `deltas` (sorted by path) with Git's own pairing of the deleted and the created files
/// (`git diff -M -l<limit>`).
pub(crate) fn paired_files(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    config: &git2::Config,
    deltas: &[TreeDelta],
    limit: usize,
    stop: &dyn Fn() -> bool,
) -> Result<Option<Vec<CommitFile>>, String> {
    let declined = Ok(None);
    let mut sources: Vec<(usize, Candidate)> = Vec::new();
    let mut targets: Vec<(usize, Candidate)> = Vec::new();
    for (index, delta) in deltas.iter().enumerate() {
        match (delta.status, delta.old, delta.new) {
            (Delta::Deleted, Some((id, mode)), _) => {
                sources.push((index, Candidate { path: delta.text(), id, mode }));
            }
            (Delta::Added, _, Some((id, mode))) => {
                targets.push((index, Candidate { path: delta.text(), id, mode }));
            }
            _ => {}
        }
    }
    let mut renamed: HashMap<usize, usize> = HashMap::new(); // target delta -> source delta
    let mut paired_sources: HashSet<usize> = HashSet::new();
    if !sources.is_empty() && !targets.is_empty() {
        let from: Vec<Candidate> =
            sources.iter().map(|(_, c)| Candidate { path: c.path.clone(), id: c.id, mode: c.mode }).collect();
        let to: Vec<Candidate> =
            targets.iter().map(|(_, c)| Candidate { path: c.path.clone(), id: c.id, mode: c.mode }).collect();
        // The attributes of the working folder count, as in Git, but not the ones that only the index has (the twin
        // `where_the_attributes_are_read`).
        let (drivers, attributes) = (OnceCell::new(), OnceCell::new());
        let rule = |path: &str| {
            if attributes.get().is_none() {
                let _ = attributes.set(working_attributes(git, location, config)?);
            }
            let found = attributes.get().or_decline("the attributes were not read")?;
            let resolved = found.resolve(path, &crate::native_patch::attributes::NoIndex)?;
            drivers_once(&drivers, config)?.rule(&resolved.get("diff"))
        };
        let blobs = RepositoryBlobs::new(repo, &rule, stop);
        let paired = pair_renames(&from, &to, limit, &blobs);
        // (a blob that cannot be read is named)
        if let Some(message) = blobs.unreadable.into_inner() {
            return Err(message);
        }
        let Ok(pairs) = paired else { return declined };
        for pair in pairs {
            renamed.insert(targets[pair.target].0, sources[pair.source].0);
            paired_sources.insert(sources[pair.source].0);
        }
    }
    let mut files = Vec::with_capacity(deltas.len());
    for (index, delta) in deltas.iter().enumerate() {
        if paired_sources.contains(&index) {
            continue;
        }
        let (code, old_path) = match delta.status {
            Delta::Added => match renamed.get(&index) {
                Some(source) => ('R', Some(deltas[*source].text())),
                None => ('A', None),
            },
            Delta::Modified => ('M', None),
            Delta::Deleted => ('D', None),
            Delta::Typechange => ('T', None),
            _ => return declined,
        };
        files.push(CommitFile { path: delta.text(), old_path, code });
    }
    Ok(Some(files))
}

/// The place in `origins` of the file that `git log --follow` takes for the origin of the added file `target`
/// ([`find_source`]), with the attributes of the working folder, if there is one, as a diff pairs. A `Decline` says why it cannot be told; an
/// error is an object that cannot be read. Only for showing a history: contents are not looked at beside their names.
#[allow(clippy::too_many_arguments)]
pub(crate) fn origin_of(
    git: &Git,
    location: &RepositoryLocation,
    repo: &Repository,
    config: &git2::Config,
    origins: &[Origin],
    target: &Candidate,
    limit: usize,
    stop: &dyn Fn() -> bool,
) -> Result<Result<Option<usize>, Decline>, String> {
    let (drivers, attributes) = (OnceCell::new(), OnceCell::new());
    let rule = |path: &str| {
        if attributes.get().is_none() {
            let _ = attributes.set(working_attributes(git, location, config)?);
        }
        let found = attributes.get().or_decline("the attributes were not read")?;
        let resolved = found.resolve(path, &crate::native_patch::attributes::NoIndex)?;
        drivers_once(&drivers, config)?.rule(&resolved.get("diff"))
    };
    let blobs = RepositoryBlobs { unchecked: true, ..RepositoryBlobs::new(repo, &rule, stop) };
    let found = find_source(origins, target, limit, &blobs);
    // (a blob that cannot be read is named)
    if let Some(message) = blobs.unreadable.into_inner() {
        return Err(message);
    }
    Ok(found)
}

/// `open` without a process, for the common case of the checkout's own folder with a `.git` directory (C#:
/// `TryReopenWorkspace`): not a linked worktree, no `core.worktree`, no links on the way. None means "ask Git".
pub(crate) fn try_open(git: &Git, path: &Path) -> Option<RepositoryLocation> {
    git.standard_attribute_files()?;
    let directory = trim_separators(&full_path(path));
    let git_directory = directory.join(".git");
    if !git_directory.is_dir()
        || git_directory.join("commondir").exists()
        || crate::links::is_link_at(&directory)
        || crate::links::is_link_at(&git_directory)
    {
        return None;
    }
    git.engine().opened.fetch_add(1, Ordering::Relaxed);
    let repo = Repository::open(&directory).ok()?;
    if repo.is_bare()
        || repo.workdir().is_none_or(|w| !same_path(w, &directory))
        || !same_path(repo.path(), &git_directory)
        || config_has(&repo.config().ok()?, "core.worktree")
    {
        return None;
    }
    // The names libgit2 reports (long names), as Git's rev-parse would.
    let directory = trim_separators(&full_path(repo.workdir()?));
    let git_directory = directory.join(".git");
    Some(RepositoryLocation {
        common_directory: git_directory.clone(),
        git_directory,
        worktree_path: Some(directory),
        is_bare: false,
    })
}

/// A commit name (a branch, a tag, `HEAD`, a short ID) resolved as `git rev-parse --verify --quiet <name>^{commit}`:
/// `Ok(None)` when it names no commit, an error where this read cannot answer: with the reason when the references cannot
/// be read, without one when the repository cannot be opened, or has replaced or grafted commits.
pub(crate) fn try_resolve_commit(
    git: &Git,
    location: &RepositoryLocation,
    name: &str,
) -> std::result::Result<Option<String>, Option<String>> {
    git.standard_attribute_files().ok_or(None)?;
    // A handle on the checkout (not the common folder): `HEAD` is the worktree's own.
    let lease = git.engine().open(git, location.command_directory(), location).ok_or(None)?;
    let repo = lease.repository();
    if location.common_directory.join("info").join("grafts").exists() {
        return Err(None);
    }
    if let Some(why) = crate::ref_store::why_replaced(repo, "") {
        return Err(Some(why).filter(|why| !why.is_empty()));
    }
    match repo.revparse_single(&format!("{name}^{{commit}}")) {
        Ok(object) => Ok(Some(object.peel_to_commit().map_err(|_| None)?.id().to_string())),
        // (tables that cannot be read say nothing about the name)
        Err(error)
            if error.class() == git2::ErrorClass::Reference
                && matches!(error.code(), git2::ErrorCode::GenericError | git2::ErrorCode::Locked)
                && crate::ref_store::has_tables(&location.common_directory) =>
        {
            Err(Some(crate::config_value::said(&error)))
        }
        Err(_) => Ok(None),
    }
}

/// A reader for the checkout or Git directory `directory` (a submodule's, for example), and what History needs to
/// print its dates.
pub(crate) fn reader_at<'a>(git: &'a Git, directory: &Path) -> Option<(Lease<'a>, Option<bool>)> {
    let location = git.open(directory).ok()?;
    commit_reader(git, &location).ok()
}

/// The commits of `include` that `exclude` does not contain, newest first, at most `limit`.
pub(crate) fn range_walk(repo: &Repository, include: Oid, exclude: RangeExclude, limit: usize) -> Option<Vec<Oid>> {
    Some(read_range(repo, include, &exclude, limit, &Cancel::default())?.ok()?.ids)
}

/// `git rev-list --count HEAD --not --branches --tags --remotes`: None when HEAD names no commit, and when a reference is
/// broken or cannot be read (Git ends there, too): what only that one has would count as lost. The same while another
/// program holds its file.
pub(crate) fn count_unreferenced(repo: &Repository) -> Option<usize> {
    let folders = ["refs/heads/", "refs/tags/", "refs/remotes/"];
    if matches!(crate::ref_store::all_below(repo, &folders), Some(Err(_)))
        || crate::held_file::one_is_held(repo.commondir(), &folders)
    {
        return None;
    }
    let mut walk = repo.revwalk().ok()?;
    walk.push_head().ok()?;
    for glob in ["refs/heads/*", "refs/tags/*", "refs/remotes/*"] {
        walk.hide_glob(glob).ok()?;
    }
    let mut count = 0;
    for id in walk {
        id.ok()?;
        count += 1;
    }
    Some(count)
}

/// How many entries `git status --porcelain=v2 --no-renames` (untracked files as Git's default prints them: a
/// folder with nothing tracked in it once) prints in the checkout at `directory`. A file the status could not read
/// counts as a change: this count says whether removing or moving the submodule loses work, and "unread" must never
/// read as "nothing there".
pub(crate) fn count_changes_inside(git: &Git, directory: &Path) -> Result<usize, Decline> {
    let location = git.open(directory).or_decline("the submodule cannot be opened")?;
    let status = read_status_with(git, &location, Rows::Whole, &|| false)?;
    let index_path = location.git_directory.join("index");
    let mut tracked_folders: HashSet<String> = HashSet::new();
    if index_path.exists() {
        let ids = git.format_at(&location.git_directory).or_decline("the format of the object ids cannot be read")?;
        let index = git.engine().indexes.read(&index_path, ids).or_decline("the index cannot be read")?;
        for entry in &index.entries {
            let mut end = 0;
            while let Some(slash) = entry.path[end..].find('/') {
                end += slash;
                tracked_folders.insert(entry.path[..end].to_string());
                end += 1;
            }
        }
    }
    let mut entries: HashSet<String> = HashSet::new();
    for unread in &status.unread {
        entries.insert(unread.path.clone());
    }
    for change in &status.changes {
        if !change.is_untracked {
            entries.insert(change.path.clone());
            continue;
        }
        let path = change.path.as_str();
        let mut key = path.to_string();
        let mut end = 0;
        while let Some(slash) = path[end..].find('/') {
            end += slash;
            if !tracked_folders.contains(&path[..end]) {
                key = format!("{}/", &path[..end]);
                break;
            }
            end += 1;
        }
        entries.insert(key);
    }
    Ok(entries.len())
}

/// Why libgit2 gave no status. Its words are not shown: they can quote a value of the file it could not parse, and an
/// address there may hold a password.
fn unread_status(repo: &Repository, error: &git2::Error) -> Decline {
    if error.is_match_limit() {
        return Decline::new(crate::errors::MATCH_LIMIT_READ);
    }
    let modules = repo.workdir().map(|top| top.join(".gitmodules")).filter(|file| file.is_file());
    let bytes = match modules.as_ref().map(std::fs::read) {
        Some(Err(reason)) => return Decline::new(format!("the file .gitmodules cannot be read ({reason})")),
        Some(Ok(bytes)) => bytes,
        None => Vec::new(),
    };
    match modules.and_then(|file| git2::Config::open(&file).err()) {
        Some(mistake) => {
            let line = line_of_mistake(mistake.message(), &bytes);
            let place = line.map(|line| format!(", line {line}")).unwrap_or_default();
            Decline::new(format!("the file .gitmodules has a mistake in it{place}"))
        }
        None => Decline::new(format!("libgit2 could not read the status ({:?}, {:?})", error.class(), error.code())),
    }
}

/// The line libgit2 stopped at. It says `(in <file>:<line>`, but not for a `\` that starts no escape.
fn line_of_mistake(said: &str, text: &[u8]) -> Option<usize> {
    if said.starts_with("failed to parse config file: ") {
        let (_, end) = said.rsplit_once(':')?;
        return end.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok();
    }
    let has_no_escape = |line: &[u8]| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let mut bytes = line.iter();
        while let Some(byte) = bytes.next() {
            if *byte == b'\\' && bytes.next().is_some_and(|next| !b"ntb\"\\".contains(next)) {
                return true;
            }
        }
        false
    };
    let comment = |line: &[u8]| matches!(line.trim_ascii_start().first(), Some(b'#' | b';'));
    text.split(|byte| *byte == b'\n').position(|line| !comment(line) && has_no_escape(line)).map(|index| index + 1)
}

#[cfg(all(test, unix))]
mod unread_status_tests {
    /// What is said when libgit2 gave no status: a mistake only where the bytes were read and do not parse.
    #[test]
    fn a_status_that_failed_names_what_is_wrong_with_gitmodules() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("sgd-unread-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = git2::Repository::init(&root).unwrap();
        let error = git2::Error::from_str("x https://u:secret@example.invalid/");
        let said = || super::unread_status(&repo, &error).reason().to_string();
        assert_eq!(said(), "libgit2 could not read the status (None, GenericError)");
        let modules = root.join(".gitmodules");
        std::fs::write(&modules, "[a]\n\tb = c\\d\n").unwrap();
        assert_eq!(said(), "the file .gitmodules has a mistake in it, line 2");
        std::fs::set_permissions(&modules, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&modules).is_err() {
            let said = said();
            assert!(said.starts_with("the file .gitmodules cannot be read (Permission denied"), "{said}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod format_tests {
    //! `Dates_follow_strict_iso_8601` and `Subjects_follow_format_subject` of `HistoryTests.cs`.
    use super::{git_subject, iso_date};

    #[test]
    fn dates_follow_strict_iso_8601() {
        let moment = 1_600_000_000; // 2020-09-13T12:26:40Z
        assert_eq!(iso_date(moment, 0, true), "2020-09-13T12:26:40Z");
        assert_eq!(iso_date(moment, 0, false), "2020-09-13T12:26:40+00:00");
        // The same wall-clock time at other offsets, as C# builds them: UTC moment minus the offset.
        assert_eq!(iso_date(moment - 330 * 60, 330, true), "2020-09-13T12:26:40+05:30");
        assert_eq!(iso_date(moment + 7 * 3600, -420, true), "2020-09-13T12:26:40-07:00");
    }

    #[test]
    fn subjects_follow_format_subject() {
        for (message, subject) in [
            ("subject", "subject"),
            ("\n \t\nfirst\nsecond  \n\nbody", "first second"),
            ("a\r\nb\r\n\r\nc", "a b"),
            ("  indented\n", "  indented"),
            ("", ""),
        ] {
            assert_eq!(git_subject(message), subject, "{message:?}");
        }
    }
}

#[cfg(test)]
mod hashing_tests {
    use super::*;

    #[test]
    fn as_many_threads_hash_as_the_time_left_is_worth() {
        let threads = |left: f64, processors| threads_to_hash(1.0, Duration::from_millis(2), left, processors);
        assert_eq!(threads(1.0, 8), 1, "2 ms are left");
        assert_eq!(threads(3.0, 8), 2);
        assert_eq!(threads(9.0, 8), 6);
        assert_eq!(threads(1e30, 64), 8, "never more than eight");
        assert_eq!((threads(1e30, 2), threads(1e30, 1)), (2, 1), "nor more than there are processors");
        assert_eq!(threads_to_hash(0.0, Duration::from_millis(2), 1.0, 8), 1, "nothing is known");
        // the same files on a slow disk
        assert_eq!(threads_to_hash(1.0, Duration::from_millis(50), 1.0, 8), 8);
    }

    fn compared(path: String, content: &[u8]) -> Compared {
        use crate::native_patch::convert::Plan;
        let id = Format::Sha1.hash(git2::ObjectType::Blob, content).unwrap();
        Compared { path, id, plan: Plan::UNTOUCHED, size: content.len() as u64, seen: None }
    }

    /// Each file has the id of its content, in its own place, whoever hashed it; one that is gone is an error, not a gap.
    #[test]
    fn one_thread_and_eight_give_the_same_ids() {
        let root = std::env::temp_dir().join(format!("sgd-hashing-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut files = Vec::new();
        for n in 0..400 {
            let content = format!("{n}\n").repeat(n * 7 % 900);
            files.push(compared(format!("f{n}"), content.as_bytes()));
            if n % 50 != 49 {
                std::fs::write(root.join(format!("f{n}")), content).unwrap();
            }
        }
        for (alone, threads) in [(ALONE, 1), (Duration::ZERO, 1), (Duration::ZERO, 8), (Duration::MAX, 8)] {
            let found =
                hashes_by(&root, &Err("nothing is converted".into()), &files, &|| false, alone, &|_, _, _| threads);
            assert_eq!(found.len(), files.len());
            for (n, (file, found)) in files.iter().zip(found).enumerate() {
                let found = found.unwrap_or_else(|| panic!("{threads} threads: {n} is missing"));
                assert_eq!(found.ok(), (n % 50 != 49).then_some(file.id), "{threads} threads: {n}");
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Cancel ends all threads after the file each has in hand. (Each of these files takes a while.)
    #[test]
    fn a_stop_ends_every_thread_that_hashes() {
        let root = std::env::temp_dir().join(format!("sgd-hashing-stop-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let files: Vec<Compared> = (0..64).map(|n| compared(format!("f{n}"), b"")).collect();
        for file in &files {
            std::fs::File::create(root.join(&file.path)).unwrap().set_len(8 * 1024 * 1024).unwrap();
        }
        for (threads, before, at_most) in [(1, 0, 0), (1, 2, 2), (8, 0, 32), (8, 1, 40)] {
            let asked = std::cell::Cell::new(0);
            let stop = || {
                asked.set(asked.get() + 1);
                asked.get() > before
            };
            let converter = Err("nothing is converted".into());
            let found = hashes_by(&root, &converter, &files, &stop, Duration::ZERO, &|_, _, _| threads);
            let hashed = found.iter().flatten().count();
            assert!(hashed <= at_most, "{threads} threads hashed {hashed} files after the stop");
            assert_eq!(asked.get(), before + 1, "nothing goes on after the stop");
        }
        let never = |_: &[Compared], _: Duration, _: &[Compared]| panic!("a thread is started after the stop");
        let found = hashes_by(&root, &Err(String::new()), &files, &|| true, ALONE, &never);
        assert!(found.iter().all(Option::is_none));
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod pool_tests {
    use super::*;

    fn lease_of<'a>(pool: &'a Pool, folder: &Path) -> Lease<'a> {
        let taken = Instant::now();
        let repository = Repository::open(folder).unwrap();
        let objects = object_folders(repository.commondir());
        let handle = Handle { repository, stamp: String::new(), last_use: Instant::now(), objects };
        Lease { pool, key: folder.to_string_lossy().into_owned(), handle: Some(handle), taken }
    }

    /// The handles of a repository, of its linked worktree and of one that borrows its objects are closed when its packs
    /// change; one in use when it is given back, and a later one stays. Another repository's stays.
    #[test]
    fn the_handles_on_an_object_folder_are_released_together() {
        let root = std::env::temp_dir().join(format!("sgd-released-handles-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (main, linked, borrower, other) =
            (root.join("main"), root.join("linked"), root.join("borrower"), root.join("other"));
        let repo = Repository::init(&main).unwrap();
        let who = git2::Signature::new("A", "a@example.com", &git2::Time::new(1_600_000_000, 0)).unwrap();
        let tree = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
        repo.commit(Some("HEAD"), &who, &who, "one", &tree, &[]).unwrap();
        repo.worktree("linked", &linked, None).unwrap();
        for folder in [&borrower, &other] {
            Repository::init(folder).unwrap();
        }
        let objects = main.join(".git").join("objects");
        std::fs::write(borrower.join(".git/objects/info/alternates"), format!("{}\n", objects.display())).unwrap();
        let pool = Pool::new(Duration::from_secs(3600));
        let idle = || {
            let state = pool.kept.state.lock().unwrap();
            let mut names: Vec<String> = state
                .handles
                .iter()
                .flat_map(|(key, handles)| handles.iter().map(|_| key.rsplit(['/', '\\']).next().unwrap().to_string()))
                .collect();
            names.sort();
            names
        };
        for folder in [&main, &linked, &borrower, &other] {
            drop(lease_of(&pool, folder));
        }
        assert_eq!(idle(), ["borrower", "linked", "main", "other"]);
        let in_use = [lease_of(&pool, &linked), lease_of(&pool, &borrower), lease_of(&pool, &other)];
        pool.release_objects(&objects);
        assert_eq!(idle(), ["other"]);
        drop(in_use);
        assert_eq!(idle(), ["other", "other"], "a handle that was in use then is closed when it is given back");
        drop(lease_of(&pool, &main));
        assert_eq!(idle(), ["main", "other", "other"], "a later one stays");
        drop(pool);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A handle nobody uses is closed by itself, with the pack it has mapped; one in use stays; the thread ends when no handle is
    /// left, and with the engine.
    #[test]
    fn an_idle_handle_closes_without_another_call() {
        let folder = std::env::temp_dir().join(format!("sgd-idle-handles-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let folder = std::fs::canonicalize(&folder).unwrap();
        let id = {
            let repo = Repository::init(&folder).unwrap();
            let who = git2::Signature::new("A", "a@example.com", &git2::Time::new(1_600_000_000, 0)).unwrap();
            let tree = repo.find_tree(repo.treebuilder(None).unwrap().write().unwrap()).unwrap();
            let id = repo.commit(Some("HEAD"), &who, &who, "packed", &tree, &[]).unwrap();
            let mut pack = repo.packbuilder().unwrap();
            pack.insert_commit(id).unwrap();
            pack.write(&repo.path().join("objects").join("pack"), 0).unwrap();
            let name = id.to_string();
            std::fs::remove_file(repo.path().join("objects").join(&name[..2]).join(&name[2..])).unwrap();
            id
        };
        // (only Linux tells what is mapped)
        let mapped = || {
            let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
            maps.lines().any(|line| line.contains(folder.to_str().unwrap()) && line.contains("/objects/pack/"))
        };
        // (not `Native::open`: it takes libgit2's search paths, and the other tests of this program could not have theirs)
        let lease = lease_of;
        let pool = Pool::new(Duration::from_millis(400));
        let kept = pool.kept.clone();
        let handles = || kept.state.lock().unwrap().handles.values().flatten().count();
        let until = |done: &dyn Fn() -> bool| {
            let begun = Instant::now();
            while !done() {
                assert!(begun.elapsed() < Duration::from_secs(60), "it did not happen");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        for _ in 0..2 {
            let lease = lease(&pool, &folder);
            assert_eq!(lease.repository().find_commit(id).unwrap().message(), Ok("packed"));
            assert!(!kept.state.lock().unwrap().sweeping, "no thread while no handle is idle");
            std::thread::sleep(Duration::from_millis(900));
            assert!(mapped() || cfg!(not(target_os = "linux")), "a handle in use stays open");
            drop(lease);
            until(&|| handles() == 0 && !mapped());
            until(&|| !kept.state.lock().unwrap().sweeping);
        }
        // the engine's end (its pool's) closes a handle at once, and the thread does not wait for its age
        let pool = Pool::new(Duration::from_secs(3600));
        let kept = Arc::downgrade(&pool.kept);
        let lease = lease(&pool, &folder);
        lease.repository().find_commit(id).unwrap();
        drop(lease);
        assert!(mapped() || cfg!(not(target_os = "linux")));
        drop(pool);
        assert!(!mapped());
        until(&|| kept.strong_count() == 0);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

#[cfg(test)]
mod unchecked_tests {
    use super::*;

    /// The places answer like a set of the names: also when the entries are not in order, when one name has two entries, and for a
    /// name that is only the start of one.
    #[test]
    fn entries_are_found_by_their_path_whatever_their_order() {
        let sandbox = crate::index_tests::common::Sandbox::new("unchecked_places");
        let repo = sandbox.init("repo");
        const NAMES: [&str; 4] = ["a", "a.b", "a0", "b"];
        for name in NAMES {
            sandbox.write(&repo, name, "text\n");
        }
        crate::index_tests::common::run(&repo, &["add", "-A"]);
        for is_turned in [false, true] {
            let mut index = crate::index::read_index(&repo.join(".git/index"), Format::Sha1).unwrap();
            if is_turned {
                index.entries.reverse();
            }
            // (as if `b` were in conflict)
            let twice = index.entries.iter().find(|entry| entry.path == "b").unwrap().clone();
            let place = index.entries.iter().position(|entry| entry.path == "b").unwrap();
            index.entries.insert(place, twice);
            let places = (0..).zip(&index.entries).filter(|(_, entry)| entry.path != "a0").map(|(place, _)| place);
            let unchecked = Unchecked::new(&index, places.collect());
            let is_found = |path: &&str| unchecked.contains(Some(&index), path);
            let found: Vec<_> = ["a", "a.", "a.b", "a0", "b", "c", ""].into_iter().filter(is_found).collect();
            assert_eq!(found, ["a", "a.b", "b"], "turned: {is_turned}");
            assert_eq!(unchecked.paths(&index).collect::<Vec<_>>(), ["a", "a.b", "b"], "turned: {is_turned}");
            assert!(!unchecked.contains(None, "a"));
        }
        let none = index_exceptions(&IndexFile::empty(Format::Sha1), false, None, true);
        assert!(!none.unchecked.contains(None, "a"));
    }
}
