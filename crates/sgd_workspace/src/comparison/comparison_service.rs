//! Port of `Comparison/ComparisonService.cs` (`ComparisonKey`, `WorktreeStamp`, `FileStamp` and the cache of completed
//! comparisons, 48 entries / 160 MB).
//!
//! Deviation: C# streams a document that fills in while Git writes the patch (`Start`); here `read` reads and builds
//! the whole document on the calling worker (the proof of concept's measured route), and colours the rows from the
//! patch text for documents up to `PATCH_COLOUR_ROWS` rows in the same pass.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use sgd_core::{DiffKind, DiffRequest, Git, RepositoryLocation};
use sgd_model::{Document, MAX_SOURCE_ROWS};

use super::timings::{self, Field};
use crate::caching::LruCache;
use crate::syntax::{self, Tokens};

/// C#: `FileStamp`. The text is another one after every write, also within one tick of the clock.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileStamp {
    state: String,
    readonly: bool,
}

/// `state` is what the engine says of the file's content.
fn stamp(path: &Path, state: Option<String>) -> Option<FileStamp> {
    let state = state?;
    // (of a link its own: where it leads to is not looked at)
    let readonly = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.permissions().readonly());
    Some(FileStamp { state, readonly })
}

/// Inputs that change whenever an uncommitted comparison could change. C#: `WorktreeStamp`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorktreeStamp {
    index: Option<FileStamp>,
    file: Option<FileStamp>,
    old_file: Option<FileStamp>,
    head: Option<String>,
}

/// C#: `ComparisonKey`. Commit comparisons are immutable (object ids); the others carry a stamp so any edit, stage
/// or commit produces a new key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ComparisonKey {
    repository: PathBuf,
    request: DiffRequest,
    stamp: Option<WorktreeStamp>,
}

impl ComparisonKey {
    /// A commit comparison: its document never changes.
    pub fn is_immutable(&self) -> bool {
        self.stamp.is_none()
    }
}

/// What a read produced.
pub struct Loaded {
    pub document: Arc<Document>,
    /// Colours from the patch text, for documents up to `PATCH_COLOUR_ROWS` rows.
    pub tokens: Option<Arc<Tokens>>,
    pub from_cache: bool,
    pub read_ms: f64,
    /// Git programs the comparison started during the read (0 for the built-in engine).
    pub children: u64,
}

/// C#: `ComparisonService`. Shared by the Changes and History comparisons of one workspace.
pub struct ComparisonService {
    completed: LruCache<ComparisonKey, Arc<Document>>,
}

impl Default for ComparisonService {
    fn default() -> Self {
        Self::new(48, 160 * 1024 * 1024)
    }
}

impl ComparisonService {
    pub fn new(max_entries: usize, max_bytes: i64) -> Self {
        ComparisonService {
            completed: LruCache::with_limits(max_entries, max_bytes, |document: &Arc<Document>| {
                document.estimated_bytes as i64
            }),
        }
    }

    pub fn cache(&self) -> &LruCache<ComparisonKey, Arc<Document>> {
        &self.completed
    }

    /// Builds the key. Reads file metadata for uncommitted comparisons, so call it off the UI thread.
    pub fn create_key(checkout: &RepositoryLocation, request: &DiffRequest, head: Option<&str>) -> ComparisonKey {
        ComparisonKey {
            repository: checkout.common_directory.clone(),
            request: request.clone(),
            stamp: (request.kind != DiffKind::Commit).then(|| Self::read_stamp(checkout, request, head)),
        }
    }

    pub fn read_stamp(checkout: &RepositoryLocation, request: &DiffRequest, head: Option<&str>) -> WorktreeStamp {
        let index = checkout.git_directory.join("index");
        let index = stamp(&index, sgd_core::index_state(&index));
        let of_file = |file: PathBuf| stamp(&file, sgd_core::file_state(&request.directory, &file));
        let head = head.map(str::to_string);
        if request.kind == DiffKind::Index {
            return WorktreeStamp { index, file: None, old_file: None, head };
        }
        WorktreeStamp {
            index,
            file: of_file(request.directory.join(&request.path)),
            old_file: request.old_path.as_ref().and_then(|old| of_file(request.directory.join(old))),
            head,
        }
    }

    pub fn try_get_cached(&self, key: &ComparisonKey) -> Option<Arc<Document>> {
        self.completed.try_get(key)
    }

    /// Reads and builds the comparison of `request` (blocking: call from a worker). A cached document is returned
    /// when its inputs are unchanged; an uncommitted comparison is cached only if its inputs did not change during
    /// the read.
    pub fn read(
        &self,
        git: &Git,
        checkout: &RepositoryLocation,
        request: &DiffRequest,
        head: Option<&str>,
    ) -> Result<Loaded> {
        self.read_timed(git, checkout, request, head, Instant::now(), 0)
    }

    /// `read` for a request that was made at `requested` and has diagnostic number `id` (`timings`): the time the
    /// worker waited to begin is the difference.
    pub fn read_timed(
        &self,
        git: &Git,
        checkout: &RepositoryLocation,
        request: &DiffRequest,
        head: Option<&str>,
        requested: Instant,
        id: u64,
    ) -> Result<Loaded> {
        let started = Instant::now();
        let children_before = Git::comparison_children();
        let key = Self::create_key(checkout, request, head);
        if let Some(document) = self.try_get_cached(&key) {
            let tokens = patch_colours(&document, request);
            let read_ms = elapsed_ms(started);
            if id != 0 {
                timings::write(
                    "read",
                    id,
                    &[
                        ("kind", Field::Word(timings::kind_name(request.kind))),
                        ("bucket", Field::Word(timings::bucket(document.source_count()))),
                        ("cache", Field::Word("hit")),
                        (
                            "onset_ms",
                            Field::Number(started.saturating_duration_since(requested).as_secs_f64() * 1000.0),
                        ),
                        ("patch_ms", Field::Number(0.0)),
                        ("document_ms", Field::Number(0.0)),
                        ("children", Field::Count(0)),
                    ],
                );
            }
            return Ok(Loaded { document, tokens, from_cache: true, read_ms, children: 0 });
        }
        let patch = git.patch(checkout, request)?;
        let read_ms = elapsed_ms(started);
        let document_started = Instant::now();
        let document = Arc::new(Document::build(&patch, MAX_SOURCE_ROWS));
        let document_ms = elapsed_ms(document_started);
        let kept = key.stamp.is_none() || key.stamp.as_ref() == Some(&Self::read_stamp(checkout, request, head));
        if kept {
            self.completed.set(key, document.clone());
        }
        let tokens = patch_colours(&document, request);
        let children = Git::comparison_children().saturating_sub(children_before);
        if id != 0 {
            timings::write(
                "read",
                id,
                &[
                    ("kind", Field::Word(timings::kind_name(request.kind))),
                    ("bucket", Field::Word(timings::bucket(document.source_count()))),
                    ("cache", Field::Word(if kept { "miss" } else { "uncached" })),
                    ("onset_ms", Field::Number(started.saturating_duration_since(requested).as_secs_f64() * 1000.0)),
                    ("patch_ms", Field::Number(read_ms)),
                    ("document_ms", Field::Number(document_ms)),
                    ("children", Field::Count(children)),
                ],
            );
        }
        Ok(Loaded { document, tokens, from_cache: false, read_ms, children })
    }
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn patch_colours(document: &Document, request: &DiffRequest) -> Option<Arc<Tokens>> {
    (document.source_count() <= syntax::PATCH_COLOUR_ROWS)
        .then(|| syntax::colour_from_rows(document, &request.path, request.old_path.as_deref()))
        .flatten()
        .map(Arc::new)
}
