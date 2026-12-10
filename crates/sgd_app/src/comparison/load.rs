//! Reading a comparison in the background and keeping completed ones. C#: `ComparisonService` (key, stamp and LRU
//! cache of 48 entries / 160 MB) and the reading half of `ComparisonWorkflow`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use anyhow::Result;
use sgd_core::{DiffKind, DiffRequest, Git, RepositoryLocation};
use sgd_model::{Document, MAX_SOURCE_ROWS};

/// C#: `FileStamp`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    readonly: bool,
}

fn stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
        created: meta.created().ok(),
        readonly: meta.permissions().readonly(),
    })
}

/// Inputs that change whenever an uncommitted comparison could change (C#: `WorktreeStamp`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WorktreeStamp {
    index: Option<FileStamp>,
    file: Option<FileStamp>,
    old_file: Option<FileStamp>,
}

fn read_stamp(location: &RepositoryLocation, request: &DiffRequest) -> WorktreeStamp {
    let index = stamp(&location.git_directory.join("index"));
    if request.kind == DiffKind::Index {
        return WorktreeStamp { index, file: None, old_file: None };
    }
    WorktreeStamp {
        index,
        file: stamp(&request.directory.join(&request.path)),
        old_file: request.old_path.as_ref().and_then(|old| stamp(&request.directory.join(old))),
    }
}

/// C#: `ComparisonKey`. Commit comparisons are immutable (object ids); the others carry a stamp so any edit, stage
/// or commit produces a new key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    repository: std::path::PathBuf,
    request: DiffRequest,
    stamp: Option<WorktreeStamp>,
}

/// Completed comparisons, least recently used first.
pub struct Cache {
    entries: Vec<(Key, Arc<Document>)>,
    max_entries: usize,
    max_bytes: u64,
}

impl Default for Cache {
    fn default() -> Self {
        Cache { entries: Vec::new(), max_entries: 48, max_bytes: 160 * 1024 * 1024 }
    }
}

impl Cache {
    fn get(&mut self, key: &Key) -> Option<Arc<Document>> {
        let position = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(position);
        let doc = entry.1.clone();
        self.entries.push(entry);
        Some(doc)
    }

    fn set(&mut self, key: Key, doc: Arc<Document>) {
        self.entries.retain(|(k, _)| k != &key);
        self.entries.push((key, doc));
        let mut bytes: u64 = self.entries.iter().map(|(_, d)| d.estimated_bytes).sum();
        while self.entries.len() > 1 && (self.entries.len() > self.max_entries || bytes > self.max_bytes) {
            let (_, removed) = self.entries.remove(0);
            bytes -= removed.estimated_bytes;
        }
    }
}

/// What a read produced.
pub struct Loaded {
    pub doc: Arc<Document>,
    /// Colours from the patch text, for documents up to `syntax::PATCH_COLOUR_ROWS` rows.
    pub tokens: Option<Arc<super::syntax::Tokens>>,
    pub from_cache: bool,
    pub read_ms: f64,
}

/// Reads and builds the comparison of `request` (blocking: call from a background thread).
pub fn read(git: &Git, location: &RepositoryLocation, request: &DiffRequest, cache: &Mutex<Cache>) -> Result<Loaded> {
    let started = Instant::now();
    let key = Key {
        repository: location.common_directory.clone(),
        request: request.clone(),
        stamp: (request.kind != DiffKind::Commit).then(|| read_stamp(location, request)),
    };
    if let Some(doc) = cache.lock().unwrap().get(&key) {
        let tokens = patch_colours(&doc, request);
        return Ok(Loaded { doc, tokens, from_cache: true, read_ms: started.elapsed().as_secs_f64() * 1000.0 });
    }
    let patch = git.patch(location, request)?;
    let read_ms = started.elapsed().as_secs_f64() * 1000.0;
    let doc = Arc::new(Document::build(&patch, MAX_SOURCE_ROWS));
    // An uncommitted comparison is cached only if its inputs did not change during the read.
    if key.stamp.is_none() || key.stamp.as_ref() == Some(&read_stamp(location, request)) {
        cache.lock().unwrap().set(key, doc.clone());
    }
    let tokens = patch_colours(&doc, request);
    Ok(Loaded { doc, tokens, from_cache: false, read_ms })
}

fn patch_colours(doc: &Document, request: &DiffRequest) -> Option<Arc<super::syntax::Tokens>> {
    (doc.source_count() <= super::syntax::PATCH_COLOUR_ROWS)
        .then(|| super::syntax::colour_from_rows(doc, &request.path, request.old_path.as_deref()))
        .flatten()
        .map(Arc::new)
}
