//! Port of `Workflow/SubmoduleScan.cs`.
//!
//! "Changed inside" for the open checkout's submodules, read after the workspace status was applied (that status
//! leaves the submodules' content out, see `RepositoryStatus::submodule_content`). One `git status` per submodule, at
//! most `PARALLEL` at a time, in the background. An answer is kept while the submodule's own stamp (index, HEAD,
//! references) is unchanged and, when the checkout is watched, no file under the submodule changed; F5 reads every
//! submodule again. Opening another checkout cancels the reads; the latest scan's answers are applied. UI thread,
//! except the reads.
//!
//! Deviations:
//! - An entity emitting `SubmoduleScanEvent::{Changed, Settled}` (C#: the `Changed` and `Settled` events).
//! - C# bounds the reads with a semaphore that blocking tasks wait on. Here the scan keeps a queue and starts the next
//!   read when one ends, so no worker thread waits for a slot.
//! - `ChangeSequence` is the checkout's `CheckoutWatch` (`sequence_under`), handed over with `set_watch`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use gpui::{AppContext as _, Context, EventEmitter, Task};
use sgd_core::{Cancel, Git, Linked, RepositoryLocation, SubmoduleCheckout, is_cancelled};

use super::{CheckoutWatch, WorkspaceSession};
use crate::settings::PathKeys;

/// Submodule reads that run at the same time.
pub const PARALLEL: usize = 2;

/// Changes inside one submodule are counted up to this many ("10,000+ changed inside").
pub const INSIDE_LIMIT: usize = 10_000;

/// C#: the `Changed` and `Settled` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmoduleScanEvent {
    /// `changed_inside` or `inside_counts` changed.
    Changed,
    /// A scan has every answer it asked for (`is_busy` turned false).
    Settled,
}

/// One submodule's answer: the stamp and change sequence it was read at, and the read (`None` while unknown).
struct Entry {
    id: u64,
    submodule: SubmoduleCheckout,
    sequence: Option<u64>,
    cancel: Linked,
    /// How many changes inside (0: none), up to `INSIDE_LIMIT`; `None` while unknown.
    inside: Option<usize>,
    done: bool,
    /// The count failed (a panic or an error that is not a cancellation): what is inside is not known, so the
    /// submodule counts as changed inside, without a number, rather than as clean; the next scan reads it again.
    failed: bool,
}

impl Entry {
    fn changed_inside(&self) -> Option<bool> {
        if self.failed {
            return Some(true);
        }
        self.inside.map(|count| count > 0)
    }
}

/// C#: `SubmoduleScan`.
#[derive(Default)]
pub struct SubmoduleScan {
    watch: Option<Arc<CheckoutWatch>>,
    entries: HashMap<String, Entry>,
    checkout: Option<String>,
    lifetime: Cancel,
    /// Changes with every reset: a read that ends in an older epoch does not hold a slot of this one.
    epoch: u64,
    next_id: u64,
    queue: VecDeque<(String, u64)>,
    running: usize,
    reads_started: usize,
    listing: bool,
    list_ticket: u64,
    list_task: Option<Task<()>>,
    changed_inside: HashSet<String>,
    inside_counts: HashMap<String, usize>,
    /// The submodules whose count failed: their changes inside are not known.
    unknown_inside: HashSet<String>,
}

impl EventEmitter<SubmoduleScanEvent> for SubmoduleScan {}

impl SubmoduleScan {
    pub fn new() -> Self {
        Self::default()
    }

    /// The watcher's change count for a folder (events at or below it): without it every scan reads every submodule
    /// again, since edits inside a submodule change none of its stamps. C#: `ChangeSequence`.
    pub fn set_watch(&mut self, watch: Arc<CheckoutWatch>) {
        self.watch = Some(watch);
    }

    /// Submodule reads started so far (tests).
    pub fn reads_started(&self) -> usize {
        self.reads_started
    }

    /// A scan is listing the submodules or reads are still running (tests, self-checks, the refresh benchmark).
    pub fn is_busy(&self) -> bool {
        self.listing || self.entries.values().any(|entry| !entry.done)
    }

    /// The submodule paths of `location`'s checkout known to have changes inside (empty for another one).
    pub fn changed_inside_for(&self, location: &RepositoryLocation) -> &HashSet<String> {
        static EMPTY: std::sync::LazyLock<HashSet<String>> = std::sync::LazyLock::new(HashSet::new);
        if self.is_scanned(location) { &self.changed_inside } else { &EMPTY }
    }

    /// The submodule paths of the scanned checkout known to have changes inside.
    pub fn changed_inside(&self) -> &HashSet<String> {
        &self.changed_inside
    }

    /// How many changes each read submodule of `location`'s checkout has inside (0: none); empty for another.
    pub fn inside_counts_for(&self, location: &RepositoryLocation) -> &HashMap<String, usize> {
        static EMPTY: std::sync::LazyLock<HashMap<String, usize>> = std::sync::LazyLock::new(HashMap::new);
        if self.is_scanned(location) { &self.inside_counts } else { &EMPTY }
    }

    /// How many changes each read submodule of the scanned checkout has inside (0: none).
    pub fn inside_counts(&self) -> &HashMap<String, usize> {
        &self.inside_counts
    }

    /// The submodules of `location`'s checkout whose changes inside could not be read (a failed or panicked count).
    pub fn unknown_inside_for(&self, location: &RepositoryLocation) -> &HashSet<String> {
        static EMPTY: std::sync::LazyLock<HashSet<String>> = std::sync::LazyLock::new(HashSet::new);
        if self.is_scanned(location) { &self.unknown_inside } else { &EMPTY }
    }

    fn is_scanned(&self, location: &RepositoryLocation) -> bool {
        self.checkout
            .as_deref()
            .is_some_and(|checkout| PathKeys::same(Some(checkout), Some(&location.git_directory.to_string_lossy())))
    }

    /// The submodule's answer is still being read (a first read, not a re-read that keeps the previous answer).
    pub fn is_reading(&self, path: &str) -> bool {
        self.entries.get(path).is_some_and(|entry| !entry.done && entry.inside.is_none())
    }

    /// After a status of `session` was applied: lists the submodules (no Git process) and reads those whose answer is
    /// not known for their current stamp. `force` reads all of them again (F5). `listed`: the submodules as
    /// `Git::list_submodule_checkouts` listed them on the worker that read the status, so the scan starts at once (a
    /// checkout without submodules is never busy).
    pub fn scan(
        &mut self,
        session: &WorkspaceSession,
        force: bool,
        listed: Option<Vec<SubmoduleCheckout>>,
        cx: &mut Context<Self>,
    ) {
        let git_directory = session.location.git_directory.to_string_lossy().into_owned();
        if session.status.submodule_content || session.location.worktree_path.is_none() {
            // The status itself says which submodules changed inside (or there is no checkout): nothing to read.
            self.reset(Some(git_directory), cx);
            return;
        }
        if self.checkout.as_deref().is_none_or(|checkout| !PathKeys::same(Some(checkout), Some(&git_directory))) {
            self.reset(Some(git_directory), cx);
        }
        if let Some(listed) = listed {
            self.list_ticket += 1;
            self.list_task = None;
            self.listing = false;
            self.reconcile(&session.git, listed, force, cx);
            return;
        }
        self.list_ticket += 1;
        let ticket = self.list_ticket;
        self.listing = true;
        let (git, location) = (session.git.clone(), session.location.clone());
        let lifetime = self.lifetime.clone();
        let list = cx.background_spawn({
            let git = git.clone();
            crate::threading::caught(async move { git.list_submodule_checkouts(&location) })
        });
        self.list_task = Some(cx.spawn(async move |this, cx| {
            let submodules = list.await;
            this.update(cx, |this, cx| {
                if ticket != this.list_ticket || lifetime.is_cancelled() {
                    return;
                }
                this.listing = false;
                this.list_task = None;
                match submodules {
                    Ok(Some(submodules)) => this.reconcile(&git, submodules, force, cx),
                    // A list that could not be read or panicked is not an empty list: what is known stays, nothing is
                    // marked as gone, and the next scan asks again.
                    Ok(None) => log::error!("the submodules could not be listed"),
                    Err(error) => log::error!("listing the submodules failed: {}", error.detail()),
                }
            })
            .ok();
        }));
    }

    /// Another checkout (or none): pending reads stop and the answers are dropped.
    pub fn reset(&mut self, checkout: Option<String>, cx: &mut Context<Self>) {
        self.list_ticket += 1;
        self.list_task = None;
        self.listing = false;
        let lifetime = std::mem::take(&mut self.lifetime);
        crate::dialogs::cancel_off_ui(lifetime, cx);
        self.epoch += 1;
        self.queue.clear();
        self.running = 0;
        self.entries.clear();
        self.checkout = checkout;
        self.publish(cx);
    }

    fn reconcile(&mut self, git: &Git, submodules: Vec<SubmoduleCheckout>, force: bool, cx: &mut Context<Self>) {
        let present: HashSet<&str> = submodules.iter().map(|submodule| submodule.path.as_str()).collect();
        let gone: Vec<String> = self.entries.keys().filter(|path| !present.contains(path.as_str())).cloned().collect();
        for path in gone {
            if let Some(entry) = self.entries.remove(&path) {
                crate::dialogs::cancel_off_ui(entry.cancel.token().clone(), cx);
            }
        }
        for submodule in submodules {
            let sequence = self.watch.as_ref().and_then(|watch| watch.sequence_under(&submodule.directory));
            if !force
                && self.entries.get(&submodule.path).is_some_and(|known| {
                    known.submodule.stamp == submodule.stamp
                        && sequence.is_some()
                        && known.sequence == sequence
                        && !known.failed
                        && (!known.done || known.changed_inside().is_some())
                })
            {
                continue;
            }
            let replaced = self.entries.remove(&submodule.path);
            if let Some(replaced) = &replaced {
                crate::dialogs::cancel_off_ui(replaced.cancel.token().clone(), cx);
            }
            self.next_id += 1;
            // The previous answer stays shown until the new one arrives (no caption flicker on every refresh).
            let entry = Entry {
                id: self.next_id,
                submodule: submodule.clone(),
                sequence,
                cancel: self.lifetime.child(),
                inside: replaced.as_ref().and_then(|replaced| replaced.inside),
                done: false,
                failed: false,
            };
            self.queue.push_back((submodule.path.clone(), entry.id));
            self.reads_started += 1;
            self.entries.insert(submodule.path, entry);
        }
        self.publish(cx);
        self.start_reads(git, cx);
        if !self.is_busy() {
            cx.emit(SubmoduleScanEvent::Settled);
        }
    }

    /// Starts queued reads while slots are free.
    fn start_reads(&mut self, git: &Git, cx: &mut Context<Self>) {
        while self.running < PARALLEL {
            let Some((path, id)) = self.queue.pop_front() else { return };
            let Some(entry) = self.entries.get_mut(&path).filter(|entry| entry.id == id) else { continue };
            if entry.cancel.is_cancelled() {
                continue;
            }
            self.running += 1;
            let epoch = self.epoch;
            let (submodule, cancel) = (entry.submodule.clone(), entry.cancel.token().clone());
            let read = cx.background_spawn({
                let (git, cancel) = (git.clone(), cancel.clone());
                crate::threading::guarded_read(
                    async move { git.count_changes_inside(&submodule, INSIDE_LIMIT, &cancel) },
                )
            });
            let git = git.clone();
            // Not stored: dropping the task of a replaced entry would leave its slot taken.
            cx.spawn(async move |this, cx| {
                let outcome = read.await;
                crate::latency::draw_main_soon();
                this.update(cx, |this, cx| {
                    if this.epoch == epoch {
                        this.running = this.running.saturating_sub(1);
                    }
                    // A cancelled read (replaced, removed or reset): its entry is not the current one any more.
                    let cancelled = cancel.is_cancelled() || outcome.as_ref().is_err_and(is_cancelled);
                    if this.epoch == epoch {
                        this.start_reads(&git, cx);
                    }
                    if cancelled {
                        return;
                    }
                    // A count that failed is not "nothing inside": the submodule is shown as changed inside without a
                    // number, and the next scan asks again.
                    let failed = outcome.is_err();
                    if let Err(error) = &outcome {
                        log::error!("counting the changes inside {path} failed: {error:#}");
                    }
                    let answer = outcome.ok();
                    let Some(current) = this.entries.get_mut(&path).filter(|entry| entry.id == id) else { return };
                    current.inside = answer;
                    current.failed = failed;
                    current.done = true;
                    this.publish(cx);
                    if !this.is_busy() {
                        cx.emit(SubmoduleScanEvent::Settled);
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn publish(&mut self, cx: &mut Context<Self>) {
        let next: HashSet<String> = self
            .entries
            .values()
            .filter(|entry| entry.changed_inside() == Some(true))
            .map(|entry| entry.submodule.path.clone())
            .collect();
        let counts: HashMap<String, usize> = self
            .entries
            .values()
            .filter_map(|entry| entry.inside.map(|count| (entry.submodule.path.clone(), count)))
            .collect();
        let unknown: HashSet<String> =
            self.entries.values().filter(|entry| entry.failed).map(|entry| entry.submodule.path.clone()).collect();
        if next == self.changed_inside && counts == self.inside_counts && unknown == self.unknown_inside {
            return;
        }
        self.changed_inside = next;
        self.inside_counts = counts;
        self.unknown_inside = unknown;
        cx.emit(SubmoduleScanEvent::Changed);
        cx.notify();
    }
}
