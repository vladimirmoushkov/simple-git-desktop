//! The in-process route: libgit2 through the `git2` crate. Ports `RouteSelector.cs`, `GitReadOptions.cs`,
//! `NativeRepositoryPool.cs`, `GitIndexFile.cs` and the native parts of `GitRepository.WorkspaceStatus.cs` and
//! `GitRepository.CommitRead.cs`, with the same conditions: a read the in-process route cannot prove identical to
//! Git's own answer returns `None`, and the caller runs the command route instead.

use crate::Git;
use crate::model::*;
use crate::parse::operation;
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

pub(crate) use crate::index::{IndexEntry, IndexFile, index_stamp, read_index_header};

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
        if let Some(key) = CHANGING.iter().find(|key| variable(key).is_some()) {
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
        if !align_search_paths(&locations) {
            return Err(Decline::new("this Git's configuration folders differ from what libgit2 searches"));
        }
        let mut files = vec![system];
        files.extend(locations.attributes_global.clone());
        // Git for Windows before 2.24 kept system files under <mingw>\etc; checking it too only adds caution.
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

/// Keeps libgit2's process-wide configuration search paths equal to the selected Git's (C#: `LibGit2Search.TryAlign`):
/// the system file is named `gitconfig` and the global files are exactly `<home>/.gitconfig` and
/// `<xdg>/git/config`. A second Git that needs other folders is refused: the first one stays.
fn align_search_paths(locations: &crate::locations::GitLocations) -> bool {
    let name = |path: &Path| path.file_name().map(|name| name.to_string_lossy().into_owned());
    let Some(system) = locations.config_system.as_deref().filter(|path| name(path).as_deref() == Some("gitconfig"))
    else {
        return false;
    };
    let home = locations.config_global.iter().find(|path| name(path).as_deref() == Some(".gitconfig"));
    let xdg = locations.config_global.iter().find(|path| {
        name(path).as_deref() == Some("config")
            && path.parent().and_then(|parent| parent.file_name()).is_some_and(|folder| folder == "git")
    });
    let (Some(home), Some(xdg)) = (home, xdg) else { return false };
    if locations.config_global.len() != 2 {
        return false;
    }
    let (Some(system), Some(home), Some(xdg)) = (system.parent(), home.parent(), xdg.parent()) else { return false };
    crate::config_context::set_search_paths(
        crate::config_context::SearchPaths {
            system: Some(system.to_path_buf()),
            global: Some(home.to_path_buf()),
            xdg: Some(xdg.to_path_buf()),
            programdata: None,
        },
        crate::config_context::Owner::Command,
    )
    .is_ok()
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
        // `includeIf "onbranch:"` is decided by HEAD when the configuration is loaded.
        location.git_directory.join("HEAD"),
    ];
    files.extend(git.shared_config_files());
    // The files the configuration files include (and theirs, a few levels down): libgit2 reads them once per handle.
    let mut index = 0;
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

/// Only text and eol attributes are "simple": they cannot change what a status or a patch shows. A plain extension
/// glob cannot affect a file with a different suffix (`name` is the file's name; None for the status check).
pub(crate) fn has_simple_attribute_text(text: &str, name: Option<&str>) -> bool {
    for line in text.lines() {
        let rule = line.trim();
        if rule.is_empty() || rule.starts_with('#') {
            continue;
        }
        let mut fields = rule.split([' ', '\t']).filter(|f| !f.is_empty());
        let pattern = fields.next().unwrap_or("");
        if let Some(name) = name
            && pattern.len() > 2
            && pattern.starts_with("*.")
            && pattern[2..].bytes().all(|b| b.is_ascii_alphanumeric())
            && !name.to_lowercase().ends_with(&pattern[1..].to_lowercase())
        {
            continue;
        }
        if name.is_none() {
            // The status: only an attribute Git applies when it compares a file matters, and libgit2 applies `text`,
            // `eol` and `crlf` itself (a macro may expand to anything, so it is not followed).
            if pattern.starts_with("[attr]") || fields.any(status_attribute_matters) {
                return false;
            }
            continue;
        }
        if fields.any(|value| !matches!(value, "text" | "-text" | "text=auto" | "eol=lf" | "eol=crlf")) {
            return false;
        }
    }
    true
}

/// An attribute setting (`name`, `-name`, `!name`, `name=value`) that changes the bytes Git compares for a file and that
/// libgit2 does not apply: `filter`, `ident` and `working-tree-encoding`.
fn status_attribute_matters(value: &str) -> bool {
    let name = value.trim_start_matches(['-', '!']);
    let name = name.split('=').next().unwrap_or(name);
    matches!(name, "filter" | "ident" | "working-tree-encoding")
}

pub(crate) fn has_simple_attribute_file(path: &Path, name: Option<&str>) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return true };
    if !metadata.is_file() {
        return true; // File.Exists is false
    }
    if metadata.len() > SMALL_WORKING_FILE_LIMIT || is_reparse_point(path) {
        return false;
    }
    // One byte more than the limit is read at most, so a file that grew after the check is never read whole.
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path).and_then(|file| {
        std::io::Read::read_to_end(&mut std::io::Read::take(file, SMALL_WORKING_FILE_LIMIT + 1), &mut bytes)
    });
    if read.is_err() || bytes.len() as u64 > SMALL_WORKING_FILE_LIMIT {
        return false;
    }
    String::from_utf8(bytes).ok().is_some_and(|text| has_simple_attribute_text(&text, name))
}

pub(crate) fn shared_attribute_files(location: &RepositoryLocation, system_files: &[PathBuf]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = system_files.to_vec();
    files.push(location.common_directory.join("info").join("attributes"));
    if !same_path(&location.common_directory, &location.git_directory) {
        files.push(location.git_directory.join("info").join("attributes"));
    }
    let user = env("USERPROFILE").map(PathBuf::from).unwrap_or_default();
    let home = env("HOME").map(PathBuf::from).unwrap_or_else(|| user.clone());
    let config_home = env("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    files.push(config_home.join("git").join("attributes"));
    if !same_path(&config_home, &user.join(".config")) {
        files.push(user.join(".config").join("git").join("attributes"));
    }
    files
}

// ---------------------------------------------------------------------------------------------------------------
// Status (GitRepository.WorkspaceStatus.cs)

pub(crate) fn config_has(config: &git2::Config, key: &str) -> bool {
    config.get_entry(key).is_ok()
}

/// Why a configuration cannot be trusted: libgit2 1.9.7 knows `includeIf` conditions `gitdir:`, `gitdir/i:` and
/// `onbranch:` only. A `hasconfig:` include is silently not followed, where Git follows it, so a value it brings (a work
/// e-mail address, a filter) would silently differ. Any scope counts: the scan reads the merged configuration.
pub(crate) fn unreadable_include(config: &git2::Config) -> Option<Decline> {
    let mut entries = config.entries(Some("^includeif\\.hasconfig:")).ok()?;
    entries.next().is_some().then(|| {
        Decline::new("a configuration file has includeIf \"hasconfig:\", which Simple Git Desktop does not follow yet")
    })
}

fn config_bool(config: &git2::Config, key: &str) -> Option<bool> {
    config.get_bool(key).ok()
}

/// The reason an attribute rule keeps the status from being read in-process (a `filter`, `ident` or
/// `working-tree-encoding` attribute, which Git applies when it compares files), or None.
fn status_attributes_problem(
    repo: &Repository,
    location: &RepositoryLocation,
    index: &IndexFile,
    attribute_files: &[PathBuf],
) -> Option<String> {
    const REASON: &str =
        "an attribute file sets filter, ident or working-tree-encoding, which Git applies when it compares files";
    if supports_workspace_attributes(repo, location, index, attribute_files) { None } else { Some(REASON.to_string()) }
}

fn supports_workspace_attributes(
    repo: &Repository,
    location: &RepositoryLocation,
    index: &IndexFile,
    attribute_files: &[PathBuf],
) -> bool {
    for file in attribute_files {
        if !has_simple_attribute_file(file, None) {
            return false;
        }
    }
    let worktree = location.worktree_path.as_ref().unwrap();
    // The working .gitattributes at each ancestor of a tracked path, including files Git's untracked list excludes.
    let mut directories: HashSet<String> = HashSet::new();
    directories.insert(String::new());
    let mut attribute_entries: HashMap<&str, &IndexEntry> = HashMap::new();
    for entry in &index.entries {
        if entry.stage != 0 && (entry.path == ".gitattributes" || entry.path.ends_with("/.gitattributes")) {
            return false;
        }
        if entry.path == ".gitattributes" || entry.path.ends_with("/.gitattributes") {
            attribute_entries.insert(&entry.path, entry);
        }
        let mut relative = entry.path.as_str();
        while let Some(split) = relative.rfind('/') {
            relative = &relative[..split];
            if !directories.insert(relative.to_string()) {
                break;
            }
        }
    }
    // The directory checks are independent file-system queries (a few per directory, about 0.1 ms each on Windows),
    // so they run on several threads; the rare attribute blob of a missing working file is read afterwards, here.
    let directories: Vec<&String> = directories.iter().collect();
    let failed = std::sync::atomic::AtomicBool::new(false);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let chunk = directories.len().div_ceil(threads).max(32);
    let missing: Vec<&IndexEntry> = std::thread::scope(|scope| {
        let workers: Vec<_> = directories
            .chunks(chunk)
            .map(|part| {
                let (failed, attribute_entries) = (&failed, &attribute_entries);
                scope.spawn(move || {
                    let mut missing = Vec::new();
                    for relative in part {
                        if failed.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        match check_attribute_directory(worktree, relative, attribute_entries) {
                            Some(Some(entry)) => missing.push(entry),
                            Some(None) => {}
                            None => failed.store(true, std::sync::atomic::Ordering::Relaxed),
                        }
                    }
                    missing
                })
            })
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap_or_default()).collect()
    });
    if failed.into_inner() {
        return false;
    }
    for entry in missing {
        let Ok(oid) = Oid::from_bytes(&entry.id) else { return false };
        let Ok(blob) = repo.find_blob(oid) else { return false };
        if blob.size() as u64 > SMALL_WORKING_FILE_LIMIT || blob.is_binary() {
            return false;
        }
        match std::str::from_utf8(blob.content()) {
            Ok(text) if has_simple_attribute_text(text, None) => {}
            _ => return false,
        }
    }
    true
}

/// One directory of `supports_workspace_attributes`: None when it rules the in-process route out (a linked
/// directory, a working attribute file that is not simple); Some(Some(entry)) when its attribute file is tracked but
/// missing on disk, so the tracked blob must be checked.
fn check_attribute_directory<'a>(
    worktree: &Path,
    relative: &str,
    attribute_entries: &HashMap<&str, &'a IndexEntry>,
) -> Option<Option<&'a IndexEntry>> {
    let directory = if relative.is_empty() { worktree.to_path_buf() } else { worktree.join(relative) };
    let index_path =
        || if relative.is_empty() { ".gitattributes".to_string() } else { format!("{relative}/.gitattributes") };
    // Windows: one attribute query per path instead of opening handles (std's metadata opens each file, about four
    // times per directory). Anything unusual (a link on the way) takes the full checks below.
    #[cfg(windows)]
    {
        const DIRECTORY: u32 = 0x10;
        const REPARSE_POINT: u32 = 0x400;
        let directory_attributes = file_attributes(&directory);
        if directory_attributes.is_none_or(|a| a & DIRECTORY != 0 && a & REPARSE_POINT == 0) {
            match file_attributes(&directory.join(".gitattributes")) {
                None => return Some(attribute_entries.get(index_path().as_str()).copied()),
                Some(a) if a & (DIRECTORY | REPARSE_POINT) == DIRECTORY => return Some(None),
                Some(a) if a & REPARSE_POINT == 0 => {
                    return has_simple_attribute_file(&directory.join(".gitattributes"), None).then_some(None);
                }
                Some(_) => {}
            }
        }
    }
    if directory.is_dir() && is_reparse_point(&directory) {
        return None;
    }
    let path = directory.join(".gitattributes");
    if !has_simple_attribute_file(&path, None) {
        return None;
    }
    if path.exists() {
        return Some(None);
    }
    Some(attribute_entries.get(index_path().as_str()).copied())
}

/// `GetFileAttributesW`: None when the path does not exist (or cannot be queried).
#[cfg(windows)]
fn file_attributes(path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileAttributesW(name: *const u16) -> u32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated wide string that outlives the call.
    let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
    (attributes != u32::MAX).then_some(attributes)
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
    read_status_with(git, location, false)
}

/// `read_status`; `no_renames` is `--no-renames` (the count of changes inside a submodule).
fn read_status_with(git: &Git, location: &RepositoryLocation, no_renames: bool) -> Result<RepositoryStatus, Decline> {
    let system_files = git.standard_attribute_files_reason()?;
    let git_directory = &location.git_directory;
    let operation_before = operation(git_directory);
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
        let index = git.engine().indexes.read(&index_path).or_decline("the index cannot be read")?;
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
    status_settings_supported(&config)?;
    let mut exceptions = IndexExceptions::default();
    let mut attribute_files = shared_attribute_files(location, &system_files);
    if let Ok(path) = config.get_path("core.attributesfile") {
        attribute_files.push(path);
    }
    match &index {
        Some(index) => {
            exceptions = index_exceptions(index);
            if let Some(reason) = status_attributes_problem(repo, location, index, &attribute_files) {
                return Err(Decline::new(reason));
            }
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
        && config_has(&config, &format!("branch.{branch_name}.merge"))
    {
        // `# branch.upstream` names the tracking branch even when it is gone (and then there is no `# branch.ab`).
        let full = repo.branch_upstream_name(head_name).or_decline("the upstream branch name cannot be read")?;
        let full = full.as_str().or_decline("the upstream branch name is not text")?;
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
    let mut changes = collect_changes(repo, directory, index.as_deref(), &config, tip, no_renames, &mut exceptions)?;
    if !index_missing && Some(index_stamp(&index_path).or_decline("the index cannot be read")?) != stamp
        || (!git.is_native() && lock.exists())
        || operation(git_directory) != operation_before
    {
        return Err(Decline::transient("the checkout changed while it was read"));
    }
    // Git's order: changed paths by name, then the unmerged ones, then the untracked ones.
    changes.sort_by(|a, b| {
        (a.is_untracked, a.is_unmerged)
            .cmp(&(b.is_untracked, b.is_unmerged))
            .then_with(|| a.path.as_bytes().cmp(b.path.as_bytes()))
    });
    Ok(RepositoryStatus {
        head: tip.map(|tip| tip.to_string()),
        branch,
        upstream: upstream_name,
        ahead,
        behind,
        changes,
        operation: operation_before,
        // The answer is the whole status, as `git status` without `--ignore-submodules`: what changed inside each
        // submodule is in it.
        submodule_content: true,
        unread: unread_sorted(std::mem::take(&mut exceptions.unread)),
        refused: None,
    })
}

/// `refs/remotes/origin/main` as `origin/main`, `refs/heads/main` as `main` (a tracking branch's short name).
fn short_reference(full: &str) -> String {
    full.strip_prefix("refs/remotes/").or_else(|| full.strip_prefix("refs/heads/")).unwrap_or(full).to_string()
}

/// The records of `git status --porcelain=v2` for the checkout, from libgit2's status and the index.
fn collect_changes(
    repo: &Repository,
    directory: &Path,
    index: Option<&IndexFile>,
    config: &git2::Config,
    tip: Option<Oid>,
    no_renames: bool,
    exceptions: &mut IndexExceptions,
) -> Result<Vec<Change>, Decline> {
    // `status.renames` falls back to `diff.renames`; true and "copies" detect, "copies" also copies (declined).
    let renames = !no_renames
        && match rename_setting(config, "status.renames").or_else(|| rename_setting(config, "diff.renames")) {
            Some(RenameSetting::Copies) => {
                return Err(Decline::new("status.renames or diff.renames is \"copies\", which looks for copies too"));
            }
            Some(RenameSetting::Off) => false,
            Some(RenameSetting::On) | None => true,
        };
    let mut options = StatusOptions::new();
    options
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(false)
        .renames_head_to_index(renames)
        .renames_index_to_workdir(false);
    let statuses = repo.statuses(Some(&mut options)).or_decline("libgit2 could not read the status")?;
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
    // The blobs the staged additions and deletions (and rename ends) carry: equal blobs on two files of one side are
    // ties Git and libgit2 may break differently.
    let (mut sources, mut targets): (Vec<Oid>, Vec<Oid>) = (Vec::new(), Vec::new());
    let mut changes: Vec<Change> = Vec::with_capacity(statuses.len());
    let refused: HashSet<String> = exceptions.unread.iter().map(|unread| unread.path.clone()).collect();
    for entry in statuses.iter() {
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
        let mut state = entry.status();
        if exceptions.unchecked.contains(path) {
            // Git does not look at the working file of an assume-unchanged or skip-worktree entry.
            state &= !(git2::Status::WT_MODIFIED | git2::Status::WT_DELETED | git2::Status::WT_TYPECHANGE);
            if state.is_empty() {
                continue;
            }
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
        if path.ends_with('/') {
            // An untracked folder libgit2 does not enter is a nested repository: Git lists it with its slash.
            let nested =
                state == git2::Status::WT_NEW && directory.join(path.trim_end_matches('/')).join(".git").exists();
            if !nested {
                return Err(Decline::new("a folder is listed as a change that is not a nested repository"));
            }
            let mut change = plain_change(path);
            change.index_code = '?';
            change.worktree_code = '?';
            change.is_untracked = true;
            changes.push(change);
            continue;
        }
        let head_to_index = entry.head_to_index();
        if let Some(delta) = &head_to_index {
            match delta.status() {
                Delta::Added => targets.push(delta.new_file().id()),
                Delta::Deleted => sources.push(delta.old_file().id()),
                Delta::Renamed => {
                    targets.push(delta.new_file().id());
                    sources.push(delta.old_file().id());
                }
                _ => {}
            }
        }
        // A submodule is a gitlink in the index or in HEAD (the deltas' modes are not asked: git2 panics on modes it
        // does not know).
        let gitlink = index.and_then(|index| index.find(path)).is_some_and(|entry| entry.mode == 0o160000)
            || head_tree
                .as_ref()
                .and_then(|tree| tree.get_path(Path::new(path)).ok())
                .is_some_and(|entry| entry.filemode() == 0o160000);
        if state.contains(git2::Status::INDEX_DELETED) && state.contains(git2::Status::WT_NEW) {
            // `git rm --cached` of a file that is still there: Git lists the staged deletion and the untracked file
            // as two records, libgit2 as one entry with both flags.
            let mut deleted = plain_change(path);
            deleted.index_code = 'D';
            changes.push(deleted);
            let mut untracked = plain_change(path);
            untracked.index_code = '?';
            untracked.worktree_code = '?';
            untracked.is_untracked = true;
            changes.push(untracked);
            continue;
        }
        let mut change = match workspace_change(path, state) {
            Some(change) => change,
            None => return Err(Decline::new("a change is a kind that is not described yet")),
        };
        if state.contains(git2::Status::INDEX_RENAMED) {
            // libgit2 names a renamed entry by its old path; Git's record is the new path, then the old one.
            let delta = head_to_index.as_ref().or_decline("a rename has no HEAD-to-index record")?;
            let old = delta.old_file().path().and_then(|old| old.to_str());
            let new = delta.new_file().path().and_then(|new| new.to_str());
            let (old, new) = old.zip(new).or_decline("a renamed path is not valid text")?;
            change.path = new.to_string();
            change.old_path = Some(old.to_string());
        }
        if gitlink {
            if change.old_path.is_some() {
                return Err(Decline::new("a submodule was renamed"));
            }
            describe_submodule(repo, config, path, state, &mut change, head_tree.as_ref(), index)?;
        }
        changes.push(change);
    }
    // Git pairs deleted and added files by similarity in its own way: libgit2's pairs are used when the candidates
    // cannot tie (no two added or two deleted files share content).
    if renames && ambiguous_renames(&changes, &sources, &targets) {
        return Err(Decline::new("deleted and added files with the same content could be renamed either way"));
    }
    Ok(changes)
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

/// Whether Git could pair the staged additions and deletions differently from libgit2: two files on one side with the
/// same content while the other side has that content too (a tie Git breaks by file name, libgit2 by its own order), or
/// so many candidates that Git's `diff.renameLimit` (1000 by default, 1,000,000 pairs) and libgit2's (200) differ.
fn ambiguous_renames(changes: &[Change], sources: &[Oid], targets: &[Oid]) -> bool {
    let mut counts: HashMap<Oid, (usize, usize)> = HashMap::new();
    for id in targets {
        counts.entry(*id).or_default().0 += 1;
    }
    for id in sources {
        counts.entry(*id).or_default().1 += 1;
    }
    if counts.values().any(|&(added, deleted)| (added >= 2 && deleted >= 1) || (deleted >= 2 && added >= 1)) {
        return true;
    }
    let added = changes.iter().filter(|c| !c.is_untracked && matches!(c.index_code, 'A' | 'R')).count();
    let deleted = changes.iter().filter(|c| !c.is_untracked && matches!(c.index_code, 'D' | 'R')).count();
    added > 1 && deleted > 1 && added * deleted > 1000
}

/// The porcelain v2 fields of a submodule record: what changed inside it and the commits HEAD and the index record.
fn describe_submodule(
    repo: &Repository,
    config: &git2::Config,
    path: &str,
    state: git2::Status,
    change: &mut Change,
    head_tree: Option<&git2::Tree<'_>>,
    index: Option<&IndexFile>,
) -> Result<(), Decline> {
    if config_has(config, "diff.ignoresubmodules") {
        return Err(Decline::new("diff.ignoreSubmodules is set, which changes what Git shows for a submodule"));
    }
    let submodule = repo
        .find_submodule(path)
        .or_decline("a submodule is not declared in .gitmodules, so its state is Git's to read")?;
    match submodule.ignore_rule() {
        git2::SubmoduleIgnore::Unspecified | git2::SubmoduleIgnore::None => {}
        _ => {
            return Err(Decline::new(format!(
                "{path} has a submodule ignore rule (ignore=...), which libgit2 does not apply as Git does"
            )));
        }
    }
    if config.entries(Some("^submodule\\..*\\.ignore$")).is_ok_and(|mut entries| entries.next().is_some()) {
        return Err(Decline::new(
            "a submodule.<name>.ignore setting is present, which libgit2 does not apply as Git does",
        ));
    }
    let found = repo
        .submodule_status(
            submodule.name().or_decline("a submodule's name is not text")?,
            git2::SubmoduleIgnore::Unspecified,
        )
        .or_decline("a submodule's state cannot be read")?;
    use git2::SubmoduleStatus as S;
    change.is_submodule = true;
    change.commit_moved = found.contains(S::WD_MODIFIED);
    change.changed_inside = found.intersects(S::WD_INDEX_MODIFIED | S::WD_WD_MODIFIED | S::WD_UNTRACKED);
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
        .and_then(|index| index.find(path))
        .filter(|entry| entry.mode == 0o160000)
        .and_then(|entry| Oid::from_bytes(&entry.id).ok());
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
    if config_bool(config, "core.sparsecheckout") == Some(true) {
        return Err(Decline::new("core.sparseCheckout is on (a sparse checkout)"));
    }
    if config_bool(config, "core.splitindex") == Some(true) {
        return Err(Decline::new("core.splitIndex is on (a split index)"));
    }
    if config_bool(config, "core.ignorestat") == Some(true) {
        return Err(Decline::new("core.ignoreStat is on"));
    }
    if config_bool(config, "core.trustctime") == Some(false) {
        return Err(Decline::new("core.trustCtime is off"));
    }
    for (key, reason) in [
        ("extensions.objectformat", "the repository's object format is not SHA-1"),
        ("attr.tree", "attr.tree names a tree Git reads attributes from, which libgit2 does not"),
        ("core.checkstat", "core.checkStat changes how Git compares file times"),
    ] {
        if config_has(config, key) {
            return Err(Decline::new(reason));
        }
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

fn unread_sorted(mut unread: Vec<UnreadPath>) -> Vec<UnreadPath> {
    unread.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    unread.dedup_by(|a, b| a.path == b.path);
    unread
}

const NOT_TEXT: &str = "its name is not valid text";

/// What single index entries ask of the status: files it leaves out (with the reason), and files whose working copy Git
/// does not look at. Any other entry of the index is read as it is.
#[derive(Default)]
struct IndexExceptions {
    /// Left out of the changes and named in `RepositoryStatus::unread`.
    unread: Vec<UnreadPath>,
    /// Assume-unchanged and skip-worktree entries: Git trusts the index and does not compare their working files.
    unchecked: HashSet<String>,
}

/// An index entry Git's status treats in a way only its own code reproduces, with the reason. A refusal covers the
/// file it concerns, never the whole status (a refused status leaves the user no Changes list, and a wrong row is
/// acted on by "Stage all").
fn index_exceptions(index: &IndexFile) -> IndexExceptions {
    let mut found = IndexExceptions::default();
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
fn can_read_objects(repo: &Repository, location: &RepositoryLocation, allow_shallow: bool) -> bool {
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
fn date_zulu(git: &Git) -> Option<Option<bool>> {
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
fn iso_date(seconds: i64, offset_minutes: i32, zulu: bool) -> String {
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
fn git_subject(message: &str) -> String {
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

fn is_utf8_encoding(commit: &git2::Commit) -> bool {
    match commit.message_encoding() {
        Ok(None) | Ok(Some("")) => true,
        Ok(Some(encoding)) => encoding.eq_ignore_ascii_case("UTF-8"),
        Err(_) => false,
    }
}

/// The commit IDs of History in Git's default order (revision.c, no limiting options): pop the newest commit from a
/// list sorted by committer date, where a parent is inserted after every queued commit with the same or a newer date;
/// parents are queued once. Returns the `wanted` IDs after the first `skip` that `keep` (a test of the message)
/// accepts, fewer when the history ends; `within` limits the walk to a set of commits (the commits of a range). None
/// where the answer cannot be given (a message that is not UTF-8 when `keep` needs it).
fn walk_order(
    repo: &Repository,
    first: Oid,
    within: Option<&HashSet<Oid>>,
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
    let mut seen: HashSet<Oid> = HashSet::new();
    seen.insert(first);
    queue.push((repo.find_commit(first).ok()?.committer().when().seconds(), Reverse(sequence), first));
    let mut matched = 0usize;
    let mut found: Vec<Oid> = Vec::with_capacity(wanted.min(1024));
    while let Some((_, _, id)) = queue.pop() {
        let current = repo.find_commit(id).ok()?;
        let accepted = match keep {
            Some(keep) => keep(current.message().ok()?),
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
            if within.is_some_and(|set| !set.contains(&parent.id())) {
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
    if !is_utf8_encoding(&current) || (zulu.is_none() && when.offset_minutes() == 0) {
        return None;
    }
    Some(Commit {
        id: id.to_string(),
        parents: current.parent_ids().map(|p| p.to_string()).collect(),
        author: author.name().ok()?.to_string(),
        date: iso_date(when.seconds(), when.offset_minutes(), zulu == Some(true)),
        subject: git_subject(current.message().ok()?),
    })
}

/// A handle for reading commits, or None where Git could answer differently (a replaced or grafted commit,
/// `log.showSignature`). A shallow repository's history ends at its boundary, as Git's does.
fn commit_reader<'a>(git: &'a Git, location: &RepositoryLocation) -> Option<(Lease<'a>, Option<bool>)> {
    git.standard_attribute_files()?;
    let zulu = date_zulu(git)?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    {
        let repo = lease.repository();
        if !can_read_objects(repo, location, true) || repo.config().ok()?.get_bool("log.showSignature").unwrap_or(false)
        {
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
    let first = Oid::from_str(tip).ok()?;
    repo.find_commit(first).ok()?;
    walk_order(repo, first, None, skip, wanted, keep)?.into_iter().map(|id| commit_record(repo, id, zulu)).collect()
}

/// What a range excludes: the commits of one commit, or of every remote-tracking branch (`--not --remotes`).
pub(crate) enum RangeExclude<'a> {
    Commit(&'a str),
    Remotes,
}

/// The commits of `include` that the excluded side does not contain, as `git rev-list` sees them.
fn range_set(repo: &Repository, include: Oid, exclude: &RangeExclude) -> Option<HashSet<Oid>> {
    let mut walk = repo.revwalk().ok()?;
    walk.push(include).ok()?;
    match exclude {
        RangeExclude::Commit(id) => walk.hide(Oid::from_str(id).ok()?).ok()?,
        RangeExclude::Remotes => {
            for reference in repo.references_glob("refs/remotes/*").ok()? {
                let id = reference.ok()?.resolve().ok()?.peel_to_commit().ok()?.id();
                walk.hide(id).ok()?;
            }
        }
    }
    let mut set = HashSet::new();
    for id in walk {
        set.insert(id.ok()?);
    }
    Some(set)
}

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
    let first = Oid::from_str(include).ok()?;
    repo.find_commit(first).ok()?;
    let set = range_set(repo, first, &exclude)?;
    let ids = walk_order(repo, first, Some(&set), 0, limit + 1, None)?;
    let commits: Vec<Commit> =
        ids.into_iter().take(limit).map(|id| commit_record(repo, id, zulu)).collect::<Option<_>>()?;
    Some((commits, set.len()))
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
    let first = Oid::from_str(head).ok()?;
    repo.find_commit(first).ok()?;
    let set = range_set(repo, first, &RangeExclude::Commit(upstream))?;
    Some(walk_order(repo, first, Some(&set), 0, limit + 1, None)?.into_iter().map(|id| id.to_string()).collect())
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
    let first = Oid::from_str(tip).ok()?;
    repo.find_commit(first).ok()?;
    let set = if local_only { Some(range_set(repo, first, &RangeExclude::Remotes)?) } else { None };
    let ids = walk_order(repo, first, set.as_ref(), 0, 1, None)?;
    match ids.first() {
        Some(id) => Some(Some(commit_record(repo, *id, zulu)?)),
        None => Some(None),
    }
}

/// `git rev-list --count <tip>`.
pub(crate) fn try_count_commits(git: &Git, location: &RepositoryLocation, tip: &str) -> Option<u64> {
    git.standard_attribute_files()?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    if !can_read_objects(repo, location, true) {
        return None;
    }
    let first = Oid::from_str(tip).ok()?;
    repo.find_commit(first).ok()?;
    let mut walk = repo.revwalk().ok()?;
    walk.push(first).ok()?;
    let mut count = 0u64;
    for id in walk {
        id.ok()?;
        count += 1;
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
    if !can_read_commit_objects(repo, location) || repo.config().ok()?.get_bool("log.showSignature").unwrap_or(false) {
        return None;
    }
    let commit = repo.revparse_single(&format!("{search}^{{commit}}")).ok()?.peel_to_commit().ok()?;
    let author = commit.author();
    let when = author.when();
    if !is_utf8_encoding(&commit) || (zulu.is_none() && when.offset_minutes() == 0) {
        return None;
    }
    Some(Commit {
        id: commit.id().to_string(),
        parents: commit.parent_ids().map(|id| id.to_string()).collect(),
        author: author.name().ok()?.to_string(),
        date: iso_date(when.seconds(), when.offset_minutes(), zulu == Some(true)),
        subject: git_subject(commit.message().ok()?),
    })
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
) -> Option<Vec<CommitFile>> {
    git.standard_attribute_files()?;
    let lease = git.engine().open(git, &object_directory(location), location)?;
    let repo = lease.repository();
    let config = repo.config().ok()?;
    if !can_read_objects(repo, location, true)
        || config_has(&config, "diff.orderFile")
        || config.get_bool("diff.relative").unwrap_or(false)
        || config_has(&config, "diff.ignoreSubmodules")
        || config.entries(Some("^submodule\\..*\\.ignore$")).ok()?.next().is_some()
    {
        return None;
    }
    let after = repo.find_commit(Oid::from_str(commit).ok()?).ok()?;
    let before = match parent {
        Some(parent) => Some(repo.find_commit(Oid::from_str(parent).ok()?).ok()?.tree().ok()?),
        None => match after.parents().next() {
            Some(first_parent) => Some(first_parent.tree().ok()?),
            None => None,
        },
    };
    let mut options = git2::DiffOptions::new();
    options.include_typechange(true);
    let mut diff = repo.diff_tree_to_tree(before.as_ref(), Some(&after.tree().ok()?), Some(&mut options)).ok()?;
    let (added, deleted): (Vec<_>, Vec<_>) = {
        let deltas: Vec<_> = diff.deltas().collect();
        (
            deltas.iter().filter(|d| d.status() == Delta::Added).map(|d| d.new_file().id()).collect(),
            deltas.iter().filter(|d| d.status() == Delta::Deleted).map(|d| d.old_file().id()).collect(),
        )
    };
    if !added.is_empty() && !deleted.is_empty() {
        let tie = |ids: &[Oid]| ids.iter().collect::<HashSet<_>>().len() != ids.len();
        if added.len() > 500 || deleted.len() > 500 || tie(&added) || tie(&deleted) {
            return None;
        }
        let mut find = git2::DiffFindOptions::new();
        find.renames(true).rename_threshold(50).rename_limit(500);
        diff.find_similar(Some(&mut find)).ok()?;
    }
    let mut files = Vec::with_capacity(diff.deltas().len());
    for delta in diff.deltas() {
        let (code, file, old_path) = match delta.status() {
            Delta::Added => ('A', delta.new_file(), None),
            Delta::Modified => ('M', delta.new_file(), None),
            Delta::Deleted => ('D', delta.old_file(), None),
            Delta::Typechange => ('T', delta.new_file(), None),
            Delta::Renamed => ('R', delta.new_file(), Some(delta.old_file().path()?.to_str()?.to_string())),
            _ => return None,
        };
        files.push(CommitFile { path: file.path()?.to_str()?.to_string(), old_path, code });
    }
    Some(files)
}

/// `open` without a process, for the common case of the checkout's own folder with a `.git` directory (C#:
/// `TryReopenWorkspace`): not a linked worktree, no `core.worktree`, no links on the way. None means "ask Git".
pub(crate) fn try_open(git: &Git, path: &Path) -> Option<RepositoryLocation> {
    git.standard_attribute_files()?;
    let directory = PathBuf::from(full_path(path).to_string_lossy().trim_end_matches(['\\', '/']));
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
    let directory = PathBuf::from(full_path(repo.workdir()?).to_string_lossy().trim_end_matches(['\\', '/']));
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
/// folder with nothing tracked in it once) prints in the checkout at `directory`.
pub(crate) fn count_changes_inside(git: &Git, directory: &Path) -> Result<usize, Decline> {
    let location = git.open(directory).or_decline("the submodule cannot be opened")?;
    let status = read_status_with(git, &location, true)?;
    let index_path = location.git_directory.join("index");
    let mut tracked_folders: HashSet<String> = HashSet::new();
    if index_path.exists() {
        let index = git.engine().indexes.read(&index_path).or_decline("the index cannot be read")?;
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
