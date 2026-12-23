//! The in-process route: libgit2 through the `git2` crate. Ports `RouteSelector.cs`, `GitReadOptions.cs`,
//! `NativeRepositoryPool.cs`, `GitIndexFile.cs` and the native parts of `GitRepository.WorkspaceStatus.cs` and
//! `GitRepository.CommitRead.cs`, with the same conditions: a read the in-process route cannot prove identical to
//! Git's own answer returns `None`, and the caller runs the command route instead.

use crate::Git;
use crate::commit_graph::CommitGraph;
use crate::model::*;
use crate::native_renames::{Candidate, pair_renames};
use crate::object_id::{Format, IdSet};
use crate::parse::{InProgress, in_progress};
use crate::paths::trim_separators;
use crate::process::{Decline, OrDecline, full_path};
use git2::{Delta, Oid, Repository, StatusOptions};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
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
        self.pool.idle.lock().unwrap().clear();
    }

    pub fn new() -> Self {
        Native {
            routes: RouteSelector::new(100.0),
            pool: Pool::default(),
            indexes: Default::default(),
            abbreviations: Default::default(),
            opened: AtomicUsize::new(0),
            scans: Default::default(),
            lfs: Default::default(),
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
        // C#: `Variable`: this instance's environment first, then the process's.
        let variable = |key: &str| self.variable(key).filter(|v| !v.is_empty());
        if let Some(key) = CHANGING.iter().find(|key| self.variable_os(key).is_some_and(|value| !value.is_empty())) {
            return Err(Decline::new(format!("{key} is set, and Git and libgit2 may not read it alike")));
        }
        if let Some(count) = variable("GIT_CONFIG_COUNT").and_then(|c| c.parse::<i32>().ok()) {
            if !(0..=64).contains(&count) {
                return Err(Decline::new("GIT_CONFIG_COUNT is out of range"));
            }
            for index in 0..count {
                let key = variable(&format!("GIT_CONFIG_KEY_{index}"))
                    .or_decline("GIT_CONFIG_COUNT is set without all of its keys")?
                    .to_ascii_lowercase();
                let allowed = matches!(key.as_str(), "core.fsmonitor" | "core.hookspath" | "core.untrackedcache")
                    || ["protocol.", "maintenance.", "gc.", "credential."].iter().any(|prefix| key.starts_with(prefix));
                if !allowed {
                    return Err(Decline::new(format!("GIT_CONFIG_COUNT sets {key}")));
                }
            }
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
const IDLE_LIFETIME: Duration = Duration::from_secs(30);

struct Handle {
    repository: Repository,
    stamp: String,
    last_use: Instant,
}

#[derive(Default)]
struct Pool {
    idle: Mutex<HashMap<String, Vec<Handle>>>,
}

pub(crate) struct Lease<'a> {
    pool: &'a Pool,
    key: String,
    handle: Option<Handle>,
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
            let mut idle = self.pool.idle.lock().unwrap();
            let handles = idle.entry(self.key.clone()).or_default();
            if handles.len() < MAX_IDLE_PER_DIRECTORY {
                handles.push(handle);
            }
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

pub(crate) fn file_stamp(path: &Path) -> String {
    if let Some(content) = crate::ref_store::files::content_stamp(path) {
        return content;
    }
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => format!("{}:{:?}", m.len(), m.modified().ok()),
        Ok(m) => format!("d:{:?}", m.modified().ok()),
        Err(_) => "-".into(),
    }
}

impl Native {
    /// Leases a handle for `directory` (a checkout or a Git directory). A handle is reused while the files whose
    /// contents libgit2 caches for the life of a handle are unchanged; idle handles older than 30 s are closed.
    pub(crate) fn open<'a>(&'a self, git: &Git, directory: &Path, location: &RepositoryLocation) -> Option<Lease<'a>> {
        git.activate_search_paths().ok()?;
        let key = full_path(directory).to_string_lossy().trim_end_matches(['\\', '/']).to_string();
        let stamp = pool_stamp(git, location);
        {
            let mut idle = self.pool.idle.lock().unwrap();
            for handles in idle.values_mut() {
                handles.retain(|h| h.last_use.elapsed() < IDLE_LIFETIME);
            }
            if let Some(handles) = idle.get_mut(&key) {
                if let Some(position) = handles.iter().rposition(|h| h.stamp == stamp) {
                    let handle = handles.remove(position);
                    handles.retain(|h| h.stamp == stamp);
                    return Some(Lease { pool: &self.pool, key, handle: Some(handle) });
                }
                handles.clear();
            }
        }
        self.opened.fetch_add(1, Ordering::Relaxed);
        let repository = Repository::open(&key).ok()?;
        // A handle on a linked worktree must see the repository's own configuration; otherwise config-dependent
        // reads cannot be trusted (C#: libgit2 0.32 did not load it).
        if !same_path(&location.common_directory, &location.git_directory)
            && repository.config().ok()?.open_level(git2::ConfigLevel::Local).is_err()
        {
            return None;
        }
        Some(Lease { pool: &self.pool, key, handle: Some(Handle { repository, stamp, last_use: Instant::now() }) })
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

pub(crate) fn is_reparse_point(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                metadata.file_attributes() & 0x400 != 0 || metadata.file_type().is_symlink()
            }
            #[cfg(not(windows))]
            {
                metadata.file_type().is_symlink()
            }
        }
        Err(_) => false,
    }
}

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
    let mut entries = config.entries(Some("^(extensions\\.worktreeconfig|core\\.bare|core\\.worktree)$")).ok()?;
    while let Some(entry) = entries.next() {
        let Ok(entry) = entry else {
            return Some(Decline::new(
                "a repository setting cannot be read where Git reads it, which is not supported yet",
            ));
        };
        if entry.level() == git2::ConfigLevel::Local && entry.include_depth() > 0 {
            return Some(Decline::new(
                "extensions.worktreeConfig, core.bare or core.worktree is set through an [include] in the repository's \
                 configuration, which Git does not read for them and libgit2 does, so the repository's setup is not \
                 read yet",
            ));
        }
    }
    None
}

/// Why a configuration cannot be trusted: libgit2 knows `includeIf` conditions `gitdir:`, `gitdir/i:` and
/// `onbranch:` only. A `hasconfig:remote.*.url:` include is silently not followed, where Git follows it when one of
/// the configured remote URLs matches its pattern, so a value it brings (a work e-mail address, a filter) would
/// silently differ. An include whose pattern matches no remote URL brings nothing in Git either and is ignored here;
/// one that matches, or that is not a form this evaluates, declines. Any scope counts: the scan reads the merged
/// configuration.
pub(crate) fn unreadable_include(config: &git2::Config) -> Option<Decline> {
    if let Some(decline) = setup_setting_through_include(config) {
        return Some(decline);
    }
    let declined = || {
        Some(Decline::new(
            "a configuration file has includeIf \"hasconfig:\" that applies here, which Simple Git Desktop does not follow yet",
        ))
    };
    let mut patterns: Vec<String> = Vec::new();
    {
        let mut entries = config.entries(Some("^includeif\\.hasconfig:")).ok()?;
        while let Some(entry) = entries.next() {
            let Ok(entry) = entry else { return declined() };
            let Ok(name) = entry.name() else { return declined() };
            let Some(condition) = name
                .get("includeif.".len()..)
                .and_then(|rest| rest.strip_suffix(".path").or_else(|| rest.strip_suffix(".Path")))
            else {
                return declined();
            };
            let Some(pattern) = condition.strip_prefix("hasconfig:remote.*.url:") else { return declined() };
            patterns.push(pattern.to_string());
        }
    }
    if patterns.is_empty() {
        return None;
    }
    let mut urls: Vec<Vec<u8>> = Vec::new();
    {
        let mut entries = config.entries(Some("^remote\\..*\\.url$")).ok()?;
        while let Some(entry) = entries.next() {
            let Ok(entry) = entry else { return declined() };
            if entry.has_value() {
                urls.push(entry.value_bytes().to_vec());
            }
        }
    }
    for pattern in &patterns {
        for url in &urls {
            // config.c `include_by_remote_url`: wildmatch with WM_PATHNAME (`*` stays inside a path part, and a
            // `**/` between slashes may match no folder at all).
            if crate::native_patch::attributes::wildmatch(pattern.as_bytes(), url, true, false) {
                return declined();
            }
        }
    }
    None
}

fn config_bool(config: &git2::Config, key: &str) -> Option<bool> {
    config.get_bool(key).ok()
}

/// What the attributes say about the bytes Git compares for one tracked file in the working folder.
#[derive(Debug, PartialEq, Eq)]
enum Conversion {
    /// Nothing Git applies that libgit2 does not (`text`, `eol` and `crlf` are libgit2's too).
    None,
    /// `filter=lfs` with the LFS filter configured and no extension: the file is compared with its pointer.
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
/// The attributes are read by lane B's matcher, which follows Git's attr.c (quoted patterns, a line starting with `!`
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
}

/// The `.gitattributes` files the index holds, read from the index this scan already parsed (not from disk again).
struct ParsedIndex<'a> {
    repo: &'a Repository,
    index: Option<&'a IndexFile>,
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

impl<'a> ConversionRules<'a> {
    fn new(
        repo: &'a Repository,
        config: &'a git2::Config,
        locations: Result<AttributeLocations, Decline>,
        index: Option<&'a IndexFile>,
        lfs: &'a crate::native_lfs::LfsCache,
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
        ConversionRules { config, attributes, index: ParsedIndex { repo, index }, lfs, stop }
    }

    /// What a `filter` attribute means: None when Git runs no driver for it (it has no command for the way in, or a
    /// process, and is not required), else what the driver makes of the file.
    fn driver(&self, driver: &str) -> Option<Conversion> {
        let configured = ["clean", "process", "required"]
            .iter()
            .any(|part| config_has(self.config, &format!("filter.{driver}.{part}")));
        if !configured {
            return None;
        }
        let extensions =
            self.config.entries(Some("^lfs\\.extension\\.")).is_ok_and(|mut entries| entries.next().is_some());
        Some(if driver == "lfs" && !extensions {
            Conversion::Lfs
        } else {
            Conversion::Other(format!("the filter \"{driver}\" converts it, which only Git applies"))
        })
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
        if matches!(resolved.get("working-tree-encoding"), Setting::Value(_)) {
            return Err("its working-tree-encoding converts it, which only Git applies".to_string());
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
        if matches!(resolved.get("working-tree-encoding"), Setting::Value(_)) {
            return Ok(Conversion::Other("its working-tree-encoding converts it, which only Git applies".to_string()));
        }
        Ok(Conversion::None)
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
    match read_status_from(git, location, Rows::Workspace, stop, previous, true) {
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
/// configuration) and no environment variable adds configuration. With a rule, Git's own answer is the whole status
/// (its rule is applied there), so this one reports the whole status too (with its note). A command Git asks its own
/// locations (the same answer for both routes); the built-in engine reads the configuration through libgit2.
fn can_leave_submodule_content(git: &Git, location: &RepositoryLocation, config: &git2::Config) -> bool {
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
        && !crate::submodules::sets_submodule_ignore(&location.git_directory.join("config.worktree"))
}

fn config_sets_submodule_ignore(config: &git2::Config) -> bool {
    config_has(config, "diff.ignoresubmodules")
        || config.entries(Some("^submodule\\..*\\.ignore$")).is_ok_and(|mut entries| entries.next().is_some())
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

/// The whole status, every untracked file on its own, what changed inside submodules included, and no renames.
pub(crate) fn whole_status(git: &Git, location: &RepositoryLocation) -> Result<RepositoryStatus, Decline> {
    read_status_with(git, location, Rows::Whole, &|| false)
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
    read_status_from(git, location, rows, stop, None, false).map(|read| read.status)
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
    /// The walk read through a link that stands where a tracked folder was.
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
        let index = git.engine().indexes.read(&index_path, ids).or_decline("the index cannot be read")?;
        if index.has_extension("link") || index.has_extension("sdir") {
            return Err(Decline::new("the index is a split or sparse index"));
        }
        if Some(index_stamp(&index_path).or_decline("the index cannot be read")?) != stamp {
            return Err(Decline::transient("the index changed while it was read"));
        }
        Some(index)
    };
    let lease = git.engine().open(git, directory, location).or_decline("the repository cannot be opened")?;
    let repo = lease.repository();
    if repo.is_bare()
        || repo.workdir().is_none_or(|w| !same_path(w, directory))
        || !same_path(repo.path(), git_directory)
    {
        return Err(Decline::new("the repository is bare or opened somewhere else than it was found"));
    }
    let config = repo.config().or_decline("the configuration cannot be read")?;
    if let Some(decline) = unreadable_include(&config) {
        return Err(decline);
    }
    // Git applies replace refs and grafts to every commit it reads (the ahead and behind counts, the tree it compares
    // the index with); libgit2 applies neither, so every row could be wrong.
    if location.common_directory.join("info").join("grafts").exists()
        || repo.references_glob("refs/replace/*").map(|mut found| found.next().is_some()).unwrap_or(true)
    {
        return Err(Decline::new(
            "the repository has replace refs or grafts, which libgit2 does not apply as Git does",
        ));
    }
    status_settings_supported(&config)?;
    let mut exceptions = IndexExceptions::default();
    // Which files are untracked and which are ignored is decided here, by Git's rules (`native_ignore`), not by libgit2's.
    let ignore =
        crate::native_ignore::Ignore::new(&config, git.standard_ignore_file()?, &location.common_directory, directory)?;
    let rules = ConversionRules::new(
        repo,
        &config,
        git.standard_attribute_locations(),
        index.as_deref(),
        &git.engine().lfs,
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
    let BranchState { tip, branch, upstream: upstream_name, ahead, behind } = branch_state(repo, &config, unborn_ok)?;
    // The workspace status leaves the submodules' content out where the command route does (what changed inside is read
    // apart, `Git::count_changes_inside`); inside a submodule (`Rows::Whole`) it is read.
    let leave_content = rows == Rows::Workspace && can_leave_submodule_content(git, location, &config);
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
            index: if index_missing { None } else { incremental::index_identity(&index_path) },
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
            let area = incremental::Scope::new(paths.iter().map(String::as_str), fold)
                .with(&kept.always)
                .with_exact(&kept.always, &kept.staged);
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
            let scope = incremental::Scope::new([], fold).with(&ask).with_exact(&ask, &[]);
            collect_changes(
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
                Some(stale),
                &mut facts,
            )?
        }
        (None, Some((area, _))) => {
            let before = exceptions.clone();
            let changes = collect_changes(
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
    let mut changes = match scoped {
        Some(changes) => changes,
        None => collect_changes(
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
            None,
            &mut facts,
        )?
        .or_decline("the scan of the working folder answered nothing")?,
    };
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
        notes: notes_sorted(std::mem::take(&mut exceptions.notes)),
    };
    let kept = inputs.map(|inputs| {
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
}

fn branch_state(repo: &Repository, config: &git2::Config, unborn_ok: bool) -> Result<BranchState, Decline> {
    // HEAD must exist (an unborn branch is Git's, except for the built-in engine), and a detached HEAD has no branch.
    let (tip, branch, head_name) = match repo.head() {
        Ok(head) => {
            let tip = head.peel_to_commit().or_decline("HEAD does not point to a commit")?.id();
            let detached = repo.head_detached().or_decline("HEAD cannot be read")?;
            let branch = if detached { None } else { head.shorthand().ok().map(str::to_string) };
            (Some(tip), branch, head.name().ok().map(str::to_string))
        }
        Err(error) if unborn_ok && error.code() == git2::ErrorCode::UnbornBranch => {
            let reference = repo.find_reference("HEAD").or_decline("HEAD cannot be read")?;
            let target = reference
                .symbolic_target()
                .or_decline("HEAD cannot be read")?
                .or_decline("HEAD cannot be read")?
                .to_string();
            let branch = target.strip_prefix("refs/heads/").map(str::to_string);
            (None, branch, Some(target))
        }
        Err(_) => return Err(Decline::new("HEAD does not point to a commit (an unborn branch)")),
    };
    let mut upstream_name = None;
    let (mut ahead, mut behind) = (0u32, 0u32);
    if let (Some(branch_name), Some(head_name)) = (&branch, &head_name)
        && config_has(config, &format!("branch.{branch_name}.merge"))
    {
        // `# branch.upstream` names the tracking branch even when it is gone (and then there is no `# branch.ab`).
        let full = crate::native_picks::tracking_reference(repo, config, head_name)
            .or_decline("the upstream branch name cannot be read")?;
        let full = full.as_str();
        match repo.find_reference(full) {
            Ok(tracking) => {
                let upstream_tip =
                    tracking.peel_to_commit().or_decline("the upstream branch does not point to a commit")?.id();
                if let Some(tip) = tip {
                    // The same count as `rev-list --left-right --count`: commits on either side of the merge base.
                    let (left, right) = repo
                        .graph_ahead_behind(tip, upstream_tip)
                        .or_decline("the branch and its upstream could not be compared")?;
                    ahead = u32::try_from(left).or_decline("the branch is too far ahead")?;
                    behind = u32::try_from(right).or_decline("the branch is too far behind")?;
                }
                upstream_name = Some(short_reference(full));
            }
            Err(error) if error.code() == git2::ErrorCode::NotFound => upstream_name = Some(short_reference(full)),
            Err(_) => return Err(Decline::new("the upstream branch cannot be read")),
        }
    }
    Ok(BranchState { tip, branch, upstream: upstream_name, ahead, behind })
}

/// What a refused status still gives: HEAD, the branch, the upstream and the operation, which need neither the index
/// nor the working folder. The checkout opens with these, History and the branches work, and Changes shows `refusal`.
pub(crate) fn read_status_basics(
    git: &Git,
    location: &RepositoryLocation,
    refusal: String,
) -> Result<RepositoryStatus, Decline> {
    let directory = location.worktree_path.as_ref().or_decline("the repository has no working folder")?;
    let lease = git.engine().open(git, directory, location).or_decline("the repository cannot be opened")?;
    let repo = lease.repository();
    let config = repo.config().or_decline("the configuration cannot be read")?;
    let BranchState { tip, branch, upstream, ahead, behind } = branch_state(repo, &config, true)?;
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
        notes: Vec::new(),
    })
}

/// `refs/remotes/origin/main` as `origin/main`, `refs/heads/main` as `main` (a tracking branch's short name).
fn short_reference(full: &str) -> String {
    full.strip_prefix("refs/remotes/").or_else(|| full.strip_prefix("refs/heads/")).unwrap_or(full).to_string()
}

/// How the stat data of the index entries are compared (`native_stale`).
fn stat_rules(config: &git2::Config, index: Option<&IndexFile>) -> crate::native_stale::StatRules {
    crate::native_stale::StatRules {
        trust_ctime: config_bool(config, "core.trustctime").unwrap_or(true),
        minimal: config.get_string("core.checkstat").is_ok_and(|value| value.eq_ignore_ascii_case("minimal")),
        index_time: index.map_or(0, |index| index.timestamp),
    }
}

/// The records of `git status --porcelain=v2` for the checkout, from libgit2's status and the index.
#[allow(clippy::too_many_arguments)]
fn collect_changes(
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
    // the files of the working folder to read again, when they are known (`native_stale::look`): it is not walked then
    looked_at: Option<Vec<crate::native_stale::Stale>>,
    facts: &mut ScanFacts,
) -> Result<Option<Vec<Change>>, Decline> {
    // `status.renames` falls back to `diff.renames`; true and "copies" detect, "copies" also copies, which are shown as
    // renames only, and the status says so.
    let renames = rows == Rows::Workspace
        && match rename_setting(config, "status.renames").or_else(|| rename_setting(config, "diff.renames")) {
            Some(RenameSetting::Copies) => {
                exceptions.notes.push(
                    "status.renames is \"copies\": copies of files are listed as new files, only renames are paired"
                        .to_string(),
                );
                true
            }
            Some(RenameSetting::Off) => false,
            Some(RenameSetting::On) | None => true,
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
    checkpoint(rules.stop)?;
    // Beside libgit2's walk (which compares the tracked files), the untracked files are listed by Git's rules.
    let fold = config_bool(config, "core.ignorecase").unwrap_or(false);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8));
    // The walk also names the tracked files that no longer look as their entry says: Git reads those again.
    let stat = stat_rules(config, index);
    let (statuses, walked) = if let Some(stale) = looked_at {
        let walked = crate::native_ignore::Walked { stale, ..Default::default() };
        ((!nothing).then(|| repo.statuses(Some(&mut options))), Ok(Some(walked)))
    } else if nothing {
        (None, Ok(Some(crate::native_ignore::Walked::default())))
    } else {
        std::thread::scope(|scope| {
            let walking = scope.spawn(|| {
                let tracked = crate::native_ignore::Tracked::new(index, fold)
                    .with_stat(stat)
                    .without_untracked(rows == Rows::Tracked);
                match area {
                    Some(area) => ignore.walk_scoped(&tracked, threads, area.roots()),
                    None => ignore.walk(&tracked, threads).map(Some),
                }
            });
            let statuses = repo.statuses(Some(&mut options));
            let walked = walking.join().unwrap_or_else(|_| Err(Decline::new("the walk of the working folder failed")));
            (Some(statuses), walked)
        })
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
    checkpoint(rules.stop)?;
    let verdicts = match index {
        Some(index) => {
            let stale = std::mem::take(&mut walked.stale);
            stale_verdicts(repo, directory, index, config, rules, stale, exceptions, rows == Rows::Tracked)?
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
    let mut changes: Vec<Change> = Vec::with_capacity(statuses.as_ref().map_or(0, |statuses| statuses.len()));
    let refused: HashSet<String> = exceptions.unread.iter().map(|unread| unread.path.clone()).collect();
    // tracked files that are there, below a junction in the place of a tracked folder (Git reads through it, libgit2 does not)
    let through: HashSet<String> = std::mem::take(&mut walked.through_links).into_iter().collect();
    for (position, entry) in statuses.iter().flat_map(|statuses| statuses.iter()).enumerate() {
        if position % 256 == 255 {
            checkpoint(rules.stop)?;
        }
        if let (Ok(path), Some(delta)) = (entry.path(), entry.head_to_index()) {
            facts.staged.push(path.to_string());
            if matches!(delta.status(), Delta::Added | Delta::Deleted) {
                facts.always.push(path.to_string());
            }
        }
        let Ok(path) = entry.path() else {
            // A name that is not text: its file is named as unread, the others keep their rows.
            let name = String::from_utf8_lossy(entry.path_bytes()).into_owned();
            if !refused.contains(&name) {
                exceptions.unread.push(UnreadPath { path: name, reason: NOT_TEXT.to_string() });
            }
            continue;
        };
        if refused.contains(path) {
            continue;
        }
        if !verdicts.is_empty() {
            seen.insert(path.to_string());
        }
        let mut state = entry.status();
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
        if exceptions.unchecked.contains(path) {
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
            let mut codes = letters.chars();
            let mut change = plain_change(path);
            change.index_code = codes.next().unwrap_or('U');
            change.worktree_code = codes.next().unwrap_or('U');
            change.is_unmerged = true;
            changes.push(change);
            continue;
        }
        let head_to_index = entry.head_to_index();
        // A submodule is a gitlink in the index or in HEAD (the deltas' modes are not asked: git2 panics on modes it
        // does not know).
        let gitlink = index.and_then(|index| index.find(path)).is_some_and(|entry| entry.mode == 0o160000)
            || head_tree
                .as_ref()
                .and_then(|tree| tree.get_path(Path::new(path)).ok())
                .is_some_and(|entry| entry.filemode() == 0o160000);
        if verdict.is_none() && state.intersects(git2::Status::WT_MODIFIED | git2::Status::WT_TYPECHANGE) {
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
        if let Some(delta) = &head_to_index
            && !state.contains(git2::Status::CONFLICTED)
        {
            match delta.status() {
                Delta::Added => targets.push((
                    changes.len(),
                    Candidate {
                        path: path.to_string(),
                        id: delta.new_file().id(),
                        mode: index.and_then(|index| index.find(path)).map_or(0, |entry| entry.mode),
                    },
                )),
                Delta::Deleted => sources.push((
                    changes.len(),
                    Candidate { path: path.to_string(), id: delta.old_file().id(), mode: head_mode(&head_tree, path) },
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
        let from: Vec<Candidate> =
            sources.iter().map(|(_, c)| Candidate { path: c.path.clone(), id: c.id, mode: c.mode }).collect();
        let to: Vec<Candidate> =
            targets.iter().map(|(_, c)| Candidate { path: c.path.clone(), id: c.id, mode: c.mode }).collect();
        let limit = config
            .get_i64("diff.renamelimit")
            .ok()
            .filter(|limit| *limit > 0)
            .map_or(STATUS_RENAME_LIMIT, |limit| limit as usize);
        let mut read = blob_reader(repo);
        for pair in pair_renames(&from, &to, limit, &mut read)? {
            let (source_row, source) = &sources[pair.source];
            let (target_row, _) = &targets[pair.target];
            gone[*source_row] = true;
            changes[*target_row].index_code = 'R';
            changes[*target_row].old_path = Some(source.path.clone());
            if source.mode == 0o160000 {
                moved_submodule.insert(*target_row, ());
            }
        }
    }
    for (row, state) in submodules {
        if gone[row] {
            continue;
        }
        let path = changes[row].path.clone();
        let mut change = std::mem::replace(&mut changes[row], plain_change(&path));
        let old_path = change.old_path.take();
        describe_submodule(
            repo,
            config,
            &path,
            state,
            leave_content,
            &mut change,
            head_tree.as_ref(),
            index,
            &mut exceptions.notes,
        )?;
        if change.index_code == '.' && change.worktree_code == '.' {
            // only what changed inside it: with the content left out, Git does not list the submodule
            gone[row] = true;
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

/// Git's answer for each tracked file whose stat data no longer fits its index entry (`native_stale`): a file of another
/// size is modified without being read; any other is read, converted as `convert_to_git` does and hashed, and is modified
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
) -> Result<HashMap<String, Verdict>, Decline> {
    use crate::native_patch::convert::{Converter, Crlf, SafeCrlf};
    if stale.is_empty() {
        return Ok(HashMap::new());
    }
    // `git status` compares without the safecrlf check (it writes nothing).
    let converter = Converter::from_config(config).map(|mut converter| {
        converter.safecrlf = SafeCrlf::Off;
        converter
    });
    let mut verdicts = HashMap::new();
    for (position, item) in stale.into_iter().enumerate() {
        if position % 64 == 63 {
            checkpoint(rules.stop)?;
        }
        if exceptions.unchecked.contains(&item.path) {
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
        let file = directory.join(&item.path);
        let hashed = if plan.crlf == Crlf::Binary && !plan.ident {
            // Nothing is converted: the file's own bytes.
            Format::of_id(id).hash_file(git2::ObjectType::Blob, &file).map_err(|error| error.to_string())
        } else {
            match std::fs::metadata(&file) {
                Ok(metadata) if metadata.len() > CONVERTED_FILE_LIMIT => {
                    Err("it is converted and larger than the built-in engine reads".to_string())
                }
                Ok(_) => match std::fs::read(&file) {
                    Ok(bytes) => {
                        let mut blob = || match repo.find_blob(id) {
                            Ok(blob) => Ok(Some(blob.content().to_vec())),
                            Err(error) => Err(error.to_string()),
                        };
                        match converter.as_ref() {
                            Ok(converter) => converter
                                .to_git(plan, &item.path, bytes, &mut blob)
                                .map_err(|stopped| match stopped {
                                    crate::native_patch::convert::Stopped::Safecrlf(text)
                                    | crate::native_patch::convert::Stopped::Cannot(text) => text,
                                })
                                .and_then(|converted| {
                                    Format::of_id(id)
                                        .hash(git2::ObjectType::Blob, &converted)
                                        .map_err(|error| error.to_string())
                                }),
                            Err(reason) => Err(reason.clone()),
                        }
                    }
                    Err(error) => Err(error.to_string()),
                },
                Err(error) => Err(error.to_string()),
            }
        };
        match hashed {
            Ok(hash) => {
                verdicts.insert(item.path, if hash == id { Verdict::Clean } else { Verdict::Modified });
                if one_is_enough && hash != id {
                    break;
                }
            }
            // A file that went away or could not be opened: libgit2's answer stands (a deleted file is its row).
            Err(reason) if std::fs::symlink_metadata(&file).is_err() => {
                let _ = reason;
            }
            Err(reason) => {
                verdicts
                    .insert(item.path, Verdict::Unread(format!("it could not be compared with its entry ({reason})")));
            }
        }
    }
    Ok(verdicts)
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
    rules.lfs.compare(&format!("{}|{path}", directory.display()), &directory.join(path), &content, rules.stop)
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
fn head_mode(tree: &Option<git2::Tree<'_>>, path: &str) -> u32 {
    tree.as_ref().and_then(|tree| tree.get_path(Path::new(path)).ok()).map_or(0, |entry| entry.filemode() as u32)
}

/// Git's rename limit for the status (`diff.renameLimit` sets it).
const STATUS_RENAME_LIMIT: usize = 1000;

/// The largest file read to look for a rename; Git reads any size, and a larger file is not worth the memory here.
const RENAME_FILE_LIMIT: usize = 64 * 1024 * 1024;

/// A reader of blobs for `pair_renames`.
pub(crate) fn blob_reader(repo: &Repository) -> impl FnMut(Oid) -> Option<Vec<u8>> + '_ {
    move |id| {
        let blob = repo.find_blob(id).ok()?;
        (blob.size() <= RENAME_FILE_LIMIT).then(|| blob.content().to_vec())
    }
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

enum RenameSetting {
    On,
    Off,
    Copies,
}

fn rename_setting(config: &git2::Config, key: &str) -> Option<RenameSetting> {
    let entry = config.get_entry(key).ok()?;
    // `[status] renames` with no value is a Boolean true (git2 panics when asked for a value that is not there).
    if !entry.has_value() {
        return Some(RenameSetting::On);
    }
    let value = std::str::from_utf8(entry.value_bytes()).ok()?.trim().to_ascii_lowercase();
    Some(match value.as_str() {
        "copy" | "copies" => RenameSetting::Copies,
        _ => {
            if config.get_bool(key).unwrap_or(true) {
                RenameSetting::On
            } else {
                RenameSetting::Off
            }
        }
    })
}

/// The porcelain v2 fields of a submodule record: what changed inside it and the commits HEAD and the index record.
#[allow(clippy::too_many_arguments)]
fn describe_submodule(
    repo: &Repository,
    config: &git2::Config,
    path: &str,
    state: git2::Status,
    leave_content: bool,
    change: &mut Change,
    head_tree: Option<&git2::Tree<'_>>,
    index: Option<&IndexFile>,
    notes: &mut Vec<String>,
) -> Result<(), Decline> {
    let submodule = repo
        .find_submodule(path)
        .or_decline("a submodule is not declared in .gitmodules, so its state is Git's to read")?;
    // An ignore rule (`diff.ignoreSubmodules`, `submodule.<name>.ignore`, `ignore=` in .gitmodules) is not applied here:
    // the row is shown with everything that changed in or about the submodule, and the status says so.
    let ruled = config_sets_submodule_ignore(config)
        || !matches!(submodule.ignore_rule(), git2::SubmoduleIgnore::Unspecified | git2::SubmoduleIgnore::None);
    if ruled {
        notes.push(format!(
            "{path}: a submodule ignore setting is set; its row is listed in full, where Git may leave parts of it out"
        ));
    }
    let found = repo
        .submodule_status(submodule.name().or_decline("a submodule's name is not text")?, git2::SubmoduleIgnore::None)
        .or_decline("a submodule's state cannot be read")?;
    use git2::SubmoduleStatus as S;
    change.is_submodule = true;
    change.commit_moved = found.contains(S::WD_MODIFIED);
    change.changed_inside =
        !leave_content && found.intersects(S::WD_INDEX_MODIFIED | S::WD_WD_MODIFIED | S::WD_UNTRACKED);
    if leave_content && !change.commit_moved && !state.contains(git2::Status::WT_DELETED) {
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
    Ok(())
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
        return Err(Decline::new("core.splitIndex is on (a split index)"));
    }
    let Ok(mut entries) = config.entries(Some("^filter\\.")) else {
        return Err(Decline::new("the filter settings cannot be read"));
    };
    // A configured filter only matters for a path an attribute sends through it (see `status_attributes_problem`).
    while let Some(entry) = entries.next() {
        if entry.is_err() {
            return Err(Decline::new("the filter settings cannot be read"));
        }
    }
    Ok(())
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
    unchecked: HashSet<String>,
    /// Where the answer differs from Git's on purpose (see `RepositoryStatus::notes`).
    notes: Vec<String>,
}

/// An index entry Git's status treats in a way only its own code reproduces, with the reason. A refusal covers the
/// file it concerns, never the whole status (a refused status leaves the user no Changes list, and a wrong row is
/// acted on by "Stage all").
///
/// `sparse_present` is the folder to look in when a sparse checkout is on: Git clears the skip-worktree bit of an entry
/// whose file is there (`clear_skip_worktree_from_present_files`) and then compares it like any other.
fn index_exceptions(index: &IndexFile, ignore_case: bool, sparse_present: Option<&Path>) -> IndexExceptions {
    let mut found = IndexExceptions::default();
    if ignore_case {
        // Two tracked names that differ only in capitals are one file where the file system ignores case: Git's status
        // reads the one working file for both, libgit2 for neither of them alike.
        let mut folded: HashMap<String, Vec<&str>> = HashMap::new();
        for entry in index.entries.iter().filter(|entry| entry.stage == 0) {
            let names = folded.entry(entry.path.to_lowercase()).or_default();
            if !names.contains(&entry.path.as_str()) {
                names.push(&entry.path);
            }
        }
        for names in folded.values().filter(|names| names.len() > 1) {
            for name in names {
                found.unread.push(UnreadPath {
                    path: (*name).to_string(),
                    reason: "another tracked name differs from it only in capitals, which this file system reads as one file"
                        .to_string(),
                });
            }
        }
    }
    for entry in &index.entries {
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
            && sparse_present.is_some_and(|folder| std::fs::symlink_metadata(folder.join(&entry.path)).is_ok())
        {
            // Git compares a file that is there like any other; libgit2 does not look at skip-worktree entries.
            found.unread.push(UnreadPath {
                path: entry.path.clone(),
                reason: "it is outside the sparse checkout but present in the working folder".to_string(),
            });
        } else if entry.assume_valid || entry.skip_worktree {
            found.unchecked.insert(entry.path.clone());
        }
    }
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
    let at_git_directory = same_path(repo.path(), &location.git_directory) && repo.is_bare() == location.is_bare;
    let at_common = same_path(repo.path(), &location.common_directory)
        && !same_path(&location.common_directory, &location.git_directory);
    (at_git_directory || at_common)
        && (allow_shallow || !repo.is_shallow())
        && !location.common_directory.join("info").join("grafts").exists()
        && repo.references_glob("refs/replace/*").map(|mut r| r.next().is_none()).unwrap_or(false)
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

/// pretty.c `format_subject` for `%s`: skip blank lines, then join the lines of the first paragraph with one space,
/// each without trailing white space (C#: `GitSubject`).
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
    match commit.message_encoding() {
        Ok(None) | Ok(Some("")) => Some(Charset::Utf8),
        Ok(Some(name)) => match name.to_ascii_lowercase().as_str() {
            "utf-8" | "utf8" => Some(Charset::Utf8),
            "iso-8859-1" | "iso8859-1" | "iso_8859-1" | "latin1" | "latin-1" | "l1" => Some(Charset::Latin1),
            "windows-1252" | "cp1252" => Some(Charset::Windows1252),
            _ => None,
        },
        Err(_) => None,
    }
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
    let note = format!("[message in {name}, which this version cannot convert: shown with replacement characters]");
    Some((lossy(commit.author().name_bytes()), format!("{subject} {note}")))
}

/// The commit IDs of History in Git's default order (revision.c, no limiting options): pop the newest commit from a
/// list sorted by committer date, where a parent is inserted after every queued commit with the same or a newer date;
/// parents are queued once. Returns the `wanted` IDs after the first `skip` that `keep` (a test of the message)
/// accepts, fewer when the history ends; `within` limits the walk to a set of commits (the commits of a range). None
/// where the answer cannot be given (a message that is not UTF-8 when `keep` needs it).
pub(crate) fn walk_order(
    repo: &Repository,
    first: Oid,
    within: Option<&dyn Within>,
    skip: usize,
    wanted: usize,
    keep: Option<&dyn Fn(&str) -> bool>,
) -> Option<Vec<Oid>> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    if within.is_some_and(|set| !set.has(&first)) {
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
        for parent in current.parents() {
            if within.is_some_and(|set| !set.has(&parent.id())) {
                continue;
            }
            if seen.insert(parent.id()) {
                sequence += 1;
                queue.push((parent.committer().when().seconds(), Reverse(sequence), parent.id()));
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

/// A handle for reading commits, or None where Git could answer differently (a replaced or grafted commit;
/// `log.showSignature` does not matter: the reads never ask for signatures). A shallow repository's history ends at its boundary, as Git's does.
pub(crate) fn commit_reader<'a>(git: &'a Git, location: &RepositoryLocation) -> Option<(Lease<'a>, Option<bool>)> {
    git.standard_attribute_files()?;
    let zulu = date_zulu(git)?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    {
        let repo = lease.repository();
        if !can_read_objects(repo, location, true) {
            return None;
        }
    }
    Some((lease, zulu))
}

/// One page of History from `tip`: the `wanted` commits after the first `skip` that `keep` accepts (all when None).
pub(crate) fn try_read_history(
    git: &Git,
    location: &RepositoryLocation,
    tip: &str,
    skip: usize,
    wanted: usize,
    keep: Option<&dyn Fn(&str) -> bool>,
) -> Option<Vec<Commit>> {
    let (lease, zulu) = commit_reader(git, location)?;
    let repo = lease.repository();
    let first = id_in(repo, tip)?;
    repo.find_commit(first).ok()?;
    walk_order(repo, first, None, skip, wanted, keep)?.into_iter().map(|id| commit_record(repo, id, zulu)).collect()
}

/// What a range excludes: the commits of one commit, or of every remote-tracking branch (`--not --remotes`).
pub(crate) enum RangeExclude<'a> {
    Commit(&'a str),
    Remotes,
}

/// A set of commits that `walk_order` can be limited to.
pub(crate) trait Within {
    fn has(&self, id: &Oid) -> bool;
    fn size(&self) -> usize;
}

impl Within for IdSet {
    fn has(&self, id: &Oid) -> bool {
        self.contains(id)
    }
    fn size(&self) -> usize {
        self.len()
    }
}

/// The id written as `text`, in the length the repository has. None for anything else, a shorter id too.
fn id_in(repo: &Repository, text: &str) -> Option<Oid> {
    Format::of(repo).ok()?.parse(text).ok()
}

/// The commits that every remote-tracking branch leads to (what `--remotes` names), as `git rev-list` takes them.
fn remote_tips(repo: &Repository) -> Option<Vec<Oid>> {
    let mut tips = Vec::new();
    for reference in repo.references_glob("refs/remotes/*").ok()? {
        // Git's `--remotes` skips a reference that does not lead to an object: a symbolic `origin/HEAD` whose
        // branch is gone, a reference to a missing object.
        let Ok(resolved) = reference.ok()?.resolve() else { continue };
        let Some(target) = resolved.target() else { continue };
        if repo.find_object(target, None).is_err() {
            continue;
        }
        tips.push(resolved.peel_to_commit().ok()?.id());
    }
    Some(tips)
}

/// The commits of `include` that the excluded side does not contain, as `git rev-list` sees them.
pub(crate) fn range_set(repo: &Repository, include: Oid, exclude: &RangeExclude) -> Option<IdSet> {
    let mut walk = repo.revwalk().ok()?;
    walk.push(include).ok()?;
    match exclude {
        RangeExclude::Commit(id) => walk.hide(id_in(repo, id)?).ok()?,
        RangeExclude::Remotes => {
            for tip in remote_tips(repo)? {
                walk.hide(tip).ok()?;
            }
        }
    }
    let mut set = IdSet::new();
    for id in walk {
        set.insert(id.ok()?);
    }
    Some(set)
}

/// The commit-graph of the repository when Git would use it for these reads and it can be read here: `core.commitGraph`
/// is not false, the repository is not shallow (Git ignores the graph there), nothing grafts or replaces a commit
/// (`can_read_objects` has checked), and its names are as long as the repository's object ids.
fn usable_graph(repo: &Repository, location: &RepositoryLocation) -> Option<CommitGraph> {
    if repo.is_shallow() {
        return None;
    }
    if let Ok(config) = repo.config()
        && config.get_entry("core.commitgraph").is_ok()
        && config.get_bool("core.commitgraph") != Ok(true)
    {
        return None;
    }
    let graph = CommitGraph::open(&location.common_directory.join("objects"))?;
    (graph.hash_len() == Format::of(repo).ok()?.raw_len()).then_some(graph)
}

/// The commits reached from some starting commits, without the ones in `hidden`: a bit per graph commit, and the
/// commits the graph does not have (newer than it) by name.
struct Reached {
    bits: Vec<u64>,
    extra: IdSet,
    count: usize,
}

impl Reached {
    fn new(graph: &CommitGraph) -> Reached {
        Reached { bits: vec![0; (graph.len() as usize).div_ceil(64)], extra: IdSet::new(), count: 0 }
    }
    fn has_position(&self, position: u32) -> bool {
        self.bits[position as usize / 64] >> (position % 64) & 1 == 1
    }
    fn mark_position(&mut self, position: u32) -> bool {
        let word = &mut self.bits[position as usize / 64];
        let mask = 1u64 << (position % 64);
        let fresh = *word & mask == 0;
        *word |= mask;
        fresh
    }
}

enum Node {
    Position(u32),
    Name(Oid),
}

fn node_of(graph: &CommitGraph, id: Oid) -> Node {
    match graph.find(id.as_bytes()) {
        Some(position) => Node::Position(position),
        None => Node::Name(id),
    }
}

/// Every commit reachable from `starts` that is not in `hidden` (a commit in `hidden` is not entered, so neither are
/// its ancestors: `hidden` holds whole ancestries). None where the graph or an object cannot be read.
fn reach(graph: &CommitGraph, repo: &Repository, starts: &[Oid], hidden: Option<&Reached>) -> Option<Reached> {
    let mut reached = Reached::new(graph);
    let mut stack: Vec<Node> = Vec::new();
    let mut parents: Vec<u32> = Vec::new();
    let push = |reached: &mut Reached, stack: &mut Vec<Node>, node: Node| match node {
        Node::Position(position) => {
            if hidden.is_some_and(|h| h.has_position(position)) || !reached.mark_position(position) {
                return;
            }
            reached.count += 1;
            stack.push(Node::Position(position));
        }
        Node::Name(id) => {
            if hidden.is_some_and(|h| h.extra.contains(&id)) || !reached.extra.insert(id) {
                return;
            }
            reached.count += 1;
            stack.push(Node::Name(id));
        }
    };
    for start in starts {
        push(&mut reached, &mut stack, node_of(graph, *start));
    }
    while let Some(node) = stack.pop() {
        match node {
            Node::Position(position) => {
                graph.parents(position, &mut parents)?;
                for parent in &parents {
                    push(&mut reached, &mut stack, Node::Position(*parent));
                }
            }
            Node::Name(id) => {
                let commit = repo.find_commit(id).ok()?;
                for parent in commit.parent_ids() {
                    push(&mut reached, &mut stack, node_of(graph, parent));
                }
            }
        }
    }
    Some(reached)
}

/// A range made through the commit-graph: the commits are bits, so a million of them take 125 KB.
struct GraphRange {
    graph: CommitGraph,
    reached: Reached,
}

impl Within for GraphRange {
    fn has(&self, id: &Oid) -> bool {
        match self.graph.find(id.as_bytes()) {
            Some(position) => self.reached.has_position(position),
            None => self.reached.extra.contains(id),
        }
    }
    fn size(&self) -> usize {
        self.reached.count
    }
}

/// `range_set` for a read that may use the commit-graph: the set of commits of `include` that `exclude` does not contain,
/// through the graph where it can be used, else by walking objects.
pub(crate) fn range_within(
    repo: &Repository,
    location: &RepositoryLocation,
    include: Oid,
    exclude: &RangeExclude,
) -> Option<Box<dyn Within>> {
    if let Some(graph) = usable_graph(repo, location) {
        let hidden_tips: Option<Vec<Oid>> = match exclude {
            RangeExclude::Commit(id) => id_in(repo, id).map(|id| vec![id]),
            RangeExclude::Remotes => remote_tips(repo),
        };
        if let Some(tips) = hidden_tips
            && let Some(hidden) = reach(&graph, repo, &tips, None)
            && let Some(reached) = reach(&graph, repo, &[include], Some(&hidden))
        {
            drop(hidden);
            crate::commit_graph::USES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Some(Box::new(GraphRange { graph, reached }));
        }
        // The graph was not good for this read: the objects are walked.
    }
    Some(Box::new(range_set(repo, include, exclude)?))
}

/// A range this large was walked through a large part of the history, which leaves megabytes of cache and mapped packs in the
/// handle: it is not pooled again.
const DISCARD_RANGE_AT: usize = 20_000;

/// A range for the sync card: the first `limit` commits in log order, and the exact number of commits.
pub(crate) fn try_read_range(
    git: &Git,
    location: &RepositoryLocation,
    include: &str,
    exclude: RangeExclude,
    limit: usize,
) -> Option<(Vec<Commit>, usize)> {
    let (lease, zulu) = commit_reader(git, location)?;
    let repo = lease.repository();
    let first = id_in(repo, include)?;
    repo.find_commit(first).ok()?;
    let set = range_within(repo, location, first, &exclude)?;
    let ids = walk_order(repo, first, Some(&*set), 0, limit + 1, None)?;
    let commits: Vec<Commit> =
        ids.into_iter().take(limit).map(|id| commit_record(repo, id, zulu)).collect::<Option<_>>()?;
    let total = set.size();
    if total >= DISCARD_RANGE_AT {
        lease.discard();
    }
    Some((commits, total))
}

/// `git rev-list --max-count=<limit + 1> <upstream>..<head>`: the IDs, newest first.
pub(crate) fn try_range_ids(
    git: &Git,
    location: &RepositoryLocation,
    head: &str,
    upstream: &str,
    limit: usize,
) -> Option<Vec<String>> {
    git.standard_attribute_files()?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    if !can_read_objects(repo, location, true) {
        return None;
    }
    let first = id_in(repo, head)?;
    repo.find_commit(first).ok()?;
    let set = range_within(repo, location, first, &RangeExclude::Commit(upstream))?;
    let ids: Vec<String> =
        walk_order(repo, first, Some(&*set), 0, limit + 1, None)?.into_iter().map(|id| id.to_string()).collect();
    if set.size() >= DISCARD_RANGE_AT {
        lease.discard();
    }
    Some(ids)
}

/// `git log --max-count=1 <tip> [--not --remotes]`: Some(None) when no commit qualifies.
pub(crate) fn try_pending_tip(
    git: &Git,
    location: &RepositoryLocation,
    tip: &str,
    local_only: bool,
) -> Option<Option<Commit>> {
    let (lease, zulu) = commit_reader(git, location)?;
    let repo = lease.repository();
    let first = id_in(repo, tip)?;
    repo.find_commit(first).ok()?;
    let set = if local_only { Some(range_within(repo, location, first, &RangeExclude::Remotes)?) } else { None };
    let ids = walk_order(repo, first, set.as_deref(), 0, 1, None)?;
    let answer = match ids.first() {
        Some(id) => Some(commit_record(repo, *id, zulu)?),
        None => None,
    };
    if set.as_ref().is_some_and(|set| set.size() >= DISCARD_RANGE_AT) {
        lease.discard();
    }
    Some(answer)
}

/// `git rev-list --count <tip>`.
pub(crate) fn try_count_commits(git: &Git, location: &RepositoryLocation, tip: &str) -> Option<u64> {
    git.standard_attribute_files()?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    if !can_read_objects(repo, location, true) {
        return None;
    }
    let first = id_in(repo, tip)?;
    repo.find_commit(first).ok()?;
    // Through the commit-graph the count needs no commit object and a bit per commit.
    if let Some(graph) = usable_graph(repo, location)
        && let Some(reached) = reach(&graph, repo, &[first], None)
    {
        crate::commit_graph::USES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return Some(reached.count as u64);
    }
    let mut walk = repo.revwalk().ok()?;
    walk.push(first).ok()?;
    let mut count = 0u64;
    for id in walk {
        id.ok()?;
        count += 1;
    }
    if count >= DISCARD_RANGE_AT as u64 {
        lease.discard();
    }
    Some(count)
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
/// read (a deeper limit is refused here; a lower one is not applied).
const MAX_TREE_DEPTH: usize = 2048;

/// The changed files between two trees (`before` None: an empty one), sorted by path, as libgit2's tree comparison with
/// type changes lists them, but opening only the folders whose tree id differs: a commit that touches one file of a
/// tree with a hundred thousand reads the trees on the way to it, not all of them. A name that is not text is shown with
/// the replacement character, as it was before (`TreeDelta::text`). Modes are Git's canonical ones (`canon_mode`: a
/// regular file is 100644 or 100755, whatever bits an old Git stored). The folders are walked with a list of pending
/// pairs, not by recursion: a tree a thousand folders deep must not use the thread's stack (History runs on a pool thread
/// with 1 MiB). Err is what could not be read, named.
pub(crate) fn tree_deltas(repo: &Repository, before: Option<Oid>, after: Oid) -> Result<Vec<TreeDelta>, String> {
    use std::collections::BTreeMap;
    type Entries = BTreeMap<Vec<u8>, (Oid, u32)>;
    const TREE: u32 = 0o040_000;
    const KIND: u32 = 0o170_000;
    /// Git's `canon_mode`.
    fn canonical(mode: u32) -> u32 {
        match mode & KIND {
            0o100_000 => 0o100_000 | if mode & 0o100 != 0 { 0o755 } else { 0o644 },
            0o120_000 => 0o120_000,
            TREE => TREE,
            _ => 0o160_000,
        }
    }
    fn entries(repo: &Repository, id: Option<Oid>) -> Result<Entries, String> {
        let mut out = Entries::new();
        let Some(id) = id else { return Ok(out) };
        let tree = repo.find_tree(id).map_err(|e| format!("the tree {id} could not be read: {}", e.message()))?;
        for entry in tree.iter() {
            out.insert(entry.name_bytes().to_vec(), (entry.id(), canonical(entry.filemode_raw() as u32)));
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
        if depth > MAX_TREE_DEPTH {
            return Err("fatal: exceeded maximum allowed tree depth".to_string());
        }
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

/// Files changed by a commit, as `git diff --name-status -z -M -l500` (or `diff-tree --root -r` for a root commit)
/// lists them: a tree comparison with Git's rename detection (50 % similar, at most 500 candidates on a side),
/// type changes, and a submodule's pointer as a modified file. None where Git's answer could differ: a rename pair
/// that could go either way (the same content on two added or two deleted files), more candidates than the rename
/// limit, and the settings that change what a diff shows.
pub(crate) fn try_list_commit_files(
    git: &Git,
    location: &RepositoryLocation,
    commit: &str,
    parent: Option<&str>,
) -> Result<Option<Vec<CommitFile>>, String> {
    let declined = Ok(None);
    if git.standard_attribute_files().is_none() {
        return declined;
    }
    let Some(lease) = git.engine().open(git, &object_directory(location), location) else { return declined };
    let repo = lease.repository();
    let Ok(config) = repo.config() else { return declined };
    let Ok(mut submodule_rules) = config.entries(Some("^submodule\\..*\\.ignore$")) else { return declined };
    if !can_read_objects(repo, location, true)
        || config_has(&config, "diff.orderFile")
        || config_has(&config, "diff.ignoreSubmodules")
        || submodule_rules.next().is_some()
    {
        return declined;
    }
    let commit_of = |name: &str| {
        let id = id_in(repo, name).ok_or_else(|| format!("{name} is not a commit id"))?;
        repo.find_commit(id).map_err(|e| format!("the commit {name} could not be read: {}", e.message()))
    };
    let after = commit_of(commit)?;
    let before = match parent {
        Some(parent) => Some(commit_of(parent)?.tree_id()),
        None => after.parents().next().map(|first_parent| first_parent.tree_id()),
    };
    // Only the folders that differ are opened (as Git's own tree comparison does): the files of a large tree that the
    // commit did not touch are never read.
    let deltas = tree_deltas(repo, before, after.tree_id())?;
    // Git's own pairing of the deleted and the created files (`git diff -M -l500`).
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
        // a blob that cannot be read is named; one that is too large is only left out of the pairing
        let mut missing: Option<String> = None;
        let mut read = |id: Oid| match repo.find_blob(id) {
            Ok(blob) => (blob.size() <= RENAME_FILE_LIMIT).then(|| blob.content().to_vec()),
            Err(error) => {
                missing.get_or_insert_with(|| format!("the blob {id} could not be read: {}", error.message()));
                None
            }
        };
        let paired = pair_renames(&from, &to, 500, &mut read);
        if let Some(message) = missing {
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

/// `open` without a process, for the common case of the checkout's own folder with a `.git` directory (C#:
/// `TryReopenWorkspace`): not a linked worktree, no `core.worktree`, no links on the way. None means "ask Git".
pub(crate) fn try_open(git: &Git, path: &Path) -> Option<RepositoryLocation> {
    git.standard_attribute_files()?;
    let directory = trim_separators(&full_path(path));
    let git_directory = directory.join(".git");
    if !git_directory.is_dir()
        || git_directory.join("commondir").exists()
        || is_reparse_point(&directory)
        || is_reparse_point(&git_directory)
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
/// `Some(Some(id))`, `Some(None)` when it names no commit, None where this read cannot answer (the repository cannot
/// be opened, or has replaced or grafted commits).
pub(crate) fn try_resolve_commit(git: &Git, location: &RepositoryLocation, name: &str) -> Option<Option<String>> {
    git.standard_attribute_files()?;
    // A handle on the checkout (not the common folder): `HEAD` is the worktree's own.
    let lease = git.engine().open(git, location.command_directory(), location)?;
    let repo = lease.repository();
    if location.common_directory.join("info").join("grafts").exists()
        || repo.references_glob("refs/replace/*").map(|mut r| r.next().is_some()).unwrap_or(true)
    {
        return None;
    }
    match repo.revparse_single(&format!("{name}^{{commit}}")) {
        Ok(object) => Some(Some(object.peel_to_commit().ok()?.id().to_string())),
        Err(error) if error.code() == git2::ErrorCode::NotFound => Some(None),
        Err(_) => Some(None),
    }
}

/// A reader for the checkout or Git directory `directory` (a submodule's, for example), and what History needs to
/// print its dates.
pub(crate) fn reader_at<'a>(git: &'a Git, directory: &Path) -> Option<(Lease<'a>, Option<bool>)> {
    let location = git.open(directory).ok()?;
    commit_reader(git, &location)
}

/// The commits of `include` that `exclude` does not contain, newest first, at most `limit`.
pub(crate) fn range_walk(repo: &Repository, include: Oid, exclude: RangeExclude, limit: usize) -> Option<Vec<Oid>> {
    let set = range_set(repo, include, &exclude)?;
    walk_order(repo, include, Some(&set), 0, limit, None)
}

/// `git rev-list --count HEAD --not --branches --tags --remotes`: None when HEAD names no commit.
pub(crate) fn count_unreferenced(repo: &Repository) -> Option<usize> {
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
