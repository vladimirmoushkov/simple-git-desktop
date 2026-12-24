//! Port of `Header/SyncCardReads.cs`: the commits card's reads, cached by repository and the commit IDs of HEAD and
//! its upstream. Opening the card first resolves the two IDs in-process (`Git::read_sync_tips`, no Git process); a
//! side whose range is cached for them is not read again, so reopening the card over an unchanged branch starts no
//! Git process. A range is stored under the IDs Core read it between, never under IDs resolved earlier. The commits no
//! remote has depend on every remote-tracking branch, so they are cached only until the next status refresh
//! (`generation`). Worker threads; the cache is thread-safe.

use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{DateTime, Utc};
use sgd_core::{Cancel, Git, GitCommitRange, RepositoryLocation};

use super::sync_card_rules::{SyncCardData, SyncCardNeeds, SyncCardRules};
use crate::caching::LruCache;
use crate::settings::PathKeys;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Outgoing,
    Incoming,
    Unpublished,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    repository: String,
    side: Side,
    head: Option<String>,
    upstream: Option<String>,
    generation: u64,
}

/// C#: `SyncCardReads`.
pub struct SyncCardReads {
    ranges: LruCache<Key, GitCommitRange>,
    range_reads: AtomicUsize,
}

impl Default for SyncCardReads {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncCardReads {
    pub fn new() -> Self {
        Self { ranges: LruCache::new(48), range_reads: AtomicUsize::new(0) }
    }

    /// Ranges read from Git so far (the self-checks and tests count cache misses with it).
    pub fn range_reads(&self) -> usize {
        self.range_reads.load(Ordering::SeqCst)
    }

    /// Reads what `needs` asks for. `generation` is the workspace's refresh count.
    pub fn read(
        &self,
        git: &Git,
        location: &RepositoryLocation,
        needs: SyncCardNeeds,
        generation: u64,
        cancel: &Cancel,
    ) -> anyhow::Result<SyncCardData> {
        let repository = PathKeys::normalize(&location.common_directory.to_string_lossy());
        let tips = git.read_sync_tips(location)?;
        cancel.check()?;

        let range = |side: Side,
                     flag: SyncCardNeeds,
                     read: &dyn Fn() -> anyhow::Result<GitCommitRange>|
         -> anyhow::Result<Option<GitCommitRange>> {
            if !needs.has(flag) {
                return Ok(None);
            }
            let unpublished = side == Side::Unpublished;
            let key = Key {
                repository: repository.clone(),
                side,
                head: tips.head.clone(),
                upstream: if unpublished { None } else { tips.upstream.clone() },
                generation: if unpublished { generation } else { 0 },
            };
            if let Some(cached) = self.ranges.try_get(&key) {
                return Ok(Some(cached));
            }
            let read_range = read()?;
            self.range_reads.fetch_add(1, Ordering::SeqCst);
            let stored = Key {
                head: read_range.head.clone(),
                upstream: if unpublished { None } else { read_range.upstream.clone() },
                ..key
            };
            self.ranges.set(stored, read_range.clone());
            Ok(Some(read_range))
        };

        // A diverged branch reads both sides at once (two processes in parallel).
        let limit = SyncCardRules::ROW_LIMIT;
        let (outgoing, incoming) = std::thread::scope(|scope| {
            let outgoing = scope.spawn(|| {
                range(Side::Outgoing, SyncCardNeeds::OUTGOING, &|| {
                    git.list_outgoing_commits_cancellable(location, limit, cancel)
                })
            });
            let incoming = range(Side::Incoming, SyncCardNeeds::INCOMING, &|| {
                git.list_incoming_commits_cancellable(location, limit, cancel)
            });
            (outgoing.join().expect("the outgoing read does not panic"), incoming)
        });
        let outgoing = outgoing?;
        let incoming = incoming?;
        let unpublished = range(Side::Unpublished, SyncCardNeeds::UNPUBLISHED, &|| {
            git.list_unpublished_commits_cancellable(location, limit, cancel)
        })?;
        let mut fetched: Option<DateTime<Utc>> = None;
        if needs.has(SyncCardNeeds::FETCH) {
            cancel.check()?;
            fetched = Git::read_last_fetch_time(location).map(DateTime::<Utc>::from);
        }
        Ok(SyncCardData { outgoing, incoming, unpublished, fetched_at: fetched, tips: Some(tips) })
    }
}
