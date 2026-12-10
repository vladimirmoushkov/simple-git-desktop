//! The in-process route (libgit2). Filled in by step 2.

use crate::model::*;
use crate::Git;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

/// How a read is performed (C#: `ReadRoute`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadRoute {
    Auto,
    Native,
    Command,
}

/// Strategy switches (C#: `GitReadOptions`).
#[derive(Debug, Clone, Copy)]
pub struct ReadOptions {
    pub status: ReadRoute,
    pub history: ReadRoute,
    pub commit_files: ReadRoute,
    /// Largest index (entry count) for which the workspace status may be read in-process.
    pub native_status_entry_limit: usize,
}

impl Default for ReadOptions {
    fn default() -> Self {
        ReadOptions { status: ReadRoute::Auto, history: ReadRoute::Auto, commit_files: ReadRoute::Auto, native_status_entry_limit: 12_000 }
    }
}

pub(crate) const RECENT_HISTORY_LIMIT: usize = 256;

pub(crate) struct RecentHistory {
    pub commits: Vec<Commit>,
    pub complete: bool,
}

#[derive(Debug)]
pub(crate) struct Native {
    pub routes: RouteSelector,
}

impl Native {
    pub fn new() -> Self {
        Native { routes: RouteSelector::new(100.0) }
    }
}

/// Per-repository choice between an in-process read and Git's own command, by measurement (C#: `RouteSelector`).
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
        if timings.native_samples == 1 && !native.is_infinite() {
            return true;
        }
        if native <= self.native_fast_enough_ms {
            return true;
        }
        let Some(command) = timings.command else { return false };
        let prefer_native = native <= command;
        if read % PROBE_INTERVAL == 0 { !prefer_native } else { prefer_native }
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

fn blend(previous: Option<f64>, sample: f64) -> f64 {
    match previous {
        Some(value) if !value.is_infinite() => value + WEIGHT * (sample - value),
        _ => sample,
    }
}

/// Version and entry count from the 12-byte header of `.git/index` (C#: `GitIndexFile.ReadHeader`).
pub(crate) fn read_index_header(path: &Path) -> Option<(u32, usize)> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"DIRC" {
        return None;
    }
    let version = u32::from_be_bytes(header[4..8].try_into().unwrap());
    let count = u32::from_be_bytes(header[8..12].try_into().unwrap());
    ((2..=4).contains(&version) && count <= i32::MAX as u32).then_some((version, count as usize))
}

pub(crate) fn try_read_status(_git: &Git, _location: &RepositoryLocation) -> Option<RepositoryStatus> {
    None
}

pub(crate) fn try_read_recent_history(_git: &Git, _location: &RepositoryLocation, _tip: &str) -> Option<RecentHistory> {
    None
}

pub(crate) fn try_list_commit_files(_git: &Git, _location: &RepositoryLocation, _commit: &str, _parent: Option<&str>) -> Option<Vec<CommitFile>> {
    None
}
