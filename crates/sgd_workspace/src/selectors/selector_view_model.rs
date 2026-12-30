//! Port of `Selectors/SelectorViewModel.cs`: a selector's rows (filter, keyboard highlight, loading, the empty message
//! and the footer commands). Cached rows show at once and are reloaded off the UI thread only when the stamp changed;
//! the latest request wins. Accepting a row closes the flyout and hands the row to the owner. UI thread.
//!
//! Deviations: C#'s delegates (`readStamp`, `read`, `accept`) become a `SelectorSource`, whose `prepare_*` closures run
//! on the UI thread (they capture the session) and return the job a worker runs; `Opened` and `Refresh` are functions
//! of the entity (`SelectorViewModel::opened(&entity, cx)`), because `BeforeOpen` and `accept` update other entities
//! and the selector itself, which must not happen inside the selector's own update. `ISelector` (the flyout control's
//! non-generic face) is not ported: the view reads the entity's accessors.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, SharedString, Task};
use sgd_core::Cancel;

use super::selector_item::{SelectorFilter, SelectorItem};
use crate::operations::{OperationError, PROGRESS_DELAY};

/// A row type: what the selector shows of it is its `SelectorItem`.
pub trait SelectorRow: AsRef<SelectorItem> + Send + Sync + 'static {}

impl<T: AsRef<SelectorItem> + Send + Sync + 'static> SelectorRow for T {}

/// Work for a worker thread, built on the UI thread.
pub type Job<R> = Box<dyn FnOnce(&Cancel) -> anyhow::Result<R> + Send>;

/// Prepares the stamp read (UI thread): what a worker runs.
pub type PrepareStamp = Rc<dyn Fn(&App) -> anyhow::Result<Job<String>>>;
/// Prepares the rows' read (UI thread): what a worker runs.
pub type PrepareRead<T> = Rc<dyn Fn(&App) -> anyhow::Result<Job<Vec<Arc<T>>>>>;
/// What choosing a row does.
pub type Accept<T> = Rc<dyn Fn(Arc<T>, &mut App)>;
/// Runs before the rows are shown.
pub type BeforeOpen = Rc<dyn Fn(&mut App)>;

/// Where a selector's rows come from and what choosing one does.
pub struct SelectorSource<T> {
    /// A cheap check (run on a worker) whether the cached rows are still current: it gives a stamp.
    pub prepare_stamp: Option<PrepareStamp>,
    /// Reads the rows (run on a worker). `None`: the rows come from `SelectorViewModel::set_items` only.
    pub prepare_read: Option<PrepareRead<T>>,
    /// Called on the UI thread with the chosen row after the flyout closes.
    pub accept: Accept<T>,
    /// Runs on the UI thread before the rows are shown (a synchronous source refreshes its rows here).
    pub before_open: Option<BeforeOpen>,
}

/// What a selector tells its flyout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectorEvent {
    /// A read of the rows found the repository busy: what was shown stays, and who asks again is told.
    ReadBusy,
    /// The selector asks its flyout to close (after a choice, or before an action opens a dialog).
    CloseRequested,
}

struct Loaded<T> {
    items: Option<Vec<Arc<T>>>,
    stamp: Option<String>,
}

/// C#: `SelectorViewModel<T>`.
pub struct SelectorViewModel<T: SelectorRow> {
    name: SharedString,
    placeholder: SharedString,
    empty_text: SharedString,
    footer: Vec<SharedString>,
    source: SelectorSource<T>,
    items: Vec<Arc<T>>,
    visible: Vec<Arc<T>>,
    stamp: Option<String>,
    filter: String,
    highlighted: Option<Arc<T>>,
    /// The user moved the highlight (arrows, a click) since the flyout opened or the filter changed; otherwise it is
    /// the default (the current item, or the first match) and follows the rows when they are re-read.
    highlight_chosen: bool,
    is_loading: bool,
    is_loading_visible: bool,
    error: Option<String>,
    /// The last read failed because the repository was busy.
    was_busy: bool,
    is_open: bool,
    generation: u64,
    cancel: Option<Cancel>,
    load_task: Task<()>,
    reveal_task: Task<()>,
}

impl<T: SelectorRow> EventEmitter<SelectorEvent> for SelectorViewModel<T> {}

impl<T: SelectorRow> SelectorViewModel<T> {
    /// `footer`: the ids of the commands shown under the rows.
    pub fn new(
        name: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        empty_text: impl Into<SharedString>,
        footer: &[&str],
        source: SelectorSource<T>,
    ) -> Self {
        Self {
            name: name.into(),
            placeholder: placeholder.into(),
            empty_text: empty_text.into(),
            footer: footer.iter().map(|id| SharedString::from(id.to_string())).collect(),
            source,
            items: Vec::new(),
            visible: Vec::new(),
            stamp: None,
            filter: String::new(),
            highlighted: None,
            highlight_chosen: false,
            is_loading: false,
            is_loading_visible: false,
            error: None,
            was_busy: false,
            is_open: false,
            generation: 0,
            cancel: None,
            load_task: Task::ready(()),
            reveal_task: Task::ready(()),
        }
    }

    pub fn name(&self) -> &SharedString {
        &self.name
    }

    pub fn placeholder(&self) -> &SharedString {
        &self.placeholder
    }

    pub fn empty_text(&self) -> &SharedString {
        &self.empty_text
    }

    /// The footer commands' ids.
    pub fn footer(&self) -> &[SharedString] {
        &self.footer
    }

    pub fn has_footer(&self) -> bool {
        !self.footer.is_empty()
    }

    pub fn items(&self) -> &[Arc<T>] {
        &self.items
    }

    pub fn visible(&self) -> &[Arc<T>] {
        &self.visible
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn highlighted(&self) -> Option<&Arc<T>> {
        self.highlighted.as_ref()
    }

    pub fn highlighted_index(&self) -> Option<usize> {
        let highlighted = self.highlighted.as_ref()?;
        self.visible.iter().position(|item| Arc::ptr_eq(item, highlighted))
    }

    pub fn is_loading(&self) -> bool {
        self.is_loading
    }

    /// "Loading…" is shown only when the read has taken 150 ms and nothing cached is shown.
    pub fn is_loading_visible(&self) -> bool {
        self.is_loading_visible
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// Empty, no-match or error text shown in place of rows.
    pub fn message(&self) -> Option<String> {
        if let (Some(error), true) = (&self.error, self.items.is_empty()) {
            Some(error.clone())
        } else if self.is_loading_visible && self.items.is_empty() {
            Some("Loading…".to_string())
        } else if self.is_loading && self.items.is_empty() {
            None
        } else if self.items.is_empty() {
            Some(self.empty_text.to_string())
        } else if self.visible.is_empty() {
            Some(format!("Nothing matches “{}”", self.filter.trim()))
        } else {
            None
        }
    }

    pub fn has_message(&self) -> bool {
        self.message().is_some()
    }

    fn item_of(item: &Arc<T>) -> &SelectorItem {
        (**item).as_ref()
    }

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        if self.filter == filter {
            return;
        }
        self.filter = filter.to_string();
        self.highlight_chosen = false;
        self.apply_filter(None);
        cx.notify();
    }

    /// The user highlighted a row (the pointer entered it): it stays on its row when the rows are re-read, until the
    /// filter changes or the flyout opens again.
    pub fn set_highlighted(&mut self, item: Option<&Arc<T>>, cx: &mut Context<Self>) {
        let same = match (&self.highlighted, item) {
            (Some(now), Some(item)) => Arc::ptr_eq(now, item),
            (None, None) => true,
            _ => false,
        };
        if same && self.highlight_chosen {
            return;
        }
        self.highlight_chosen = true;
        self.highlighted = item.cloned();
        cx.notify();
    }

    /// Replaces the rows (a synchronous source such as the recent repositories, or a reload).
    pub fn set_items(&mut self, items: Vec<Arc<T>>, stamp: Option<String>, cx: &mut Context<Self>) {
        // A highlight the user chose stays on its row; the default one is recomputed, so re-read rows whose current
        // item changed (another worktree was opened since the cached rows were read) open on the new current item.
        let key =
            if self.highlight_chosen { self.highlighted.as_ref().map(|h| Self::item_of(h).key.clone()) } else { None };
        self.items = items;
        self.stamp = stamp;
        self.error = None;
        self.apply_filter(key);
        cx.notify();
    }

    /// Forgets the cached rows (the repository changed).
    pub fn invalidate(&mut self, cx: &mut Context<Self>) {
        self.cancel_load();
        self.stamp = None;
        self.items = Vec::new();
        self.visible = Vec::new();
        self.highlighted = None;
        self.error = None;
        self.is_loading = false;
        self.is_loading_visible = false;
        cx.notify();
    }

    fn cancel_load(&mut self) {
        self.generation += 1;
        if let Some(cancel) = self.cancel.take() {
            // Cancelling may wait for what it stops; not on the UI thread (C#: `OffUiCancellation`).
            std::thread::spawn(move || cancel.cancel());
        }
        self.load_task = Task::ready(());
        self.reveal_task = Task::ready(());
    }

    /// The flyout opened: reset the filter, show cached rows at once and reload if the repository changed.
    pub fn opened(this: &Entity<Self>, cx: &mut App) {
        let before_open = this.read(cx).source.before_open.clone();
        if let Some(before_open) = before_open {
            before_open(cx);
        }
        this.update(cx, |this, cx| {
            this.is_open = true;
            this.highlight_chosen = false;
            this.filter.clear();
            this.apply_filter(None);
            if this.source.prepare_read.is_some() {
                this.reload(cx);
            }
            cx.notify();
        });
    }

    pub fn closed(&mut self, cx: &mut Context<Self>) {
        self.is_open = false;
        self.is_loading_visible = false;
        cx.notify();
    }

    /// Asks the flyout to close (before an action opens a dialog over the window).
    pub fn request_close(&mut self, cx: &mut Context<Self>) {
        if self.is_open {
            cx.emit(SelectorEvent::CloseRequested);
        }
    }

    /// Re-reads the rows now if the flyout is open (after a write changed them); otherwise on the next open.
    pub fn refresh(this: &Entity<Self>, cx: &mut App) {
        this.update(cx, |this, _| this.stamp = None);
        if !this.read(cx).is_open {
            return;
        }
        let before_open = this.read(cx).source.before_open.clone();
        if let Some(before_open) = before_open {
            before_open(cx);
        }
        this.update(cx, |this, cx| {
            if this.source.prepare_read.is_some() {
                this.reload(cx);
            }
        });
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.cancel_load();
        self.was_busy = false;
        let generation = self.generation;
        let cancel = Cancel::new();
        self.cancel = Some(cancel.clone());
        let cached_stamp = self.stamp.clone();
        self.is_loading = true;
        self.is_loading_visible = false;
        let app: &App = cx;
        let stamp_job = match self.source.prepare_stamp.as_ref().map(|prepare| prepare(app)).transpose() {
            Ok(job) => job,
            Err(error) => return self.failed(&error, cx),
        };
        let read_job = match self.source.prepare_read.as_ref().map(|prepare| prepare(app)).transpose() {
            Ok(Some(job)) => job,
            Ok(None) => return,
            Err(error) => return self.failed(&error, cx),
        };
        self.reveal_task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PROGRESS_DELAY).await;
            this.update(cx, |this, cx| {
                if this.generation == generation && this.is_loading {
                    this.is_loading_visible = true;
                    cx.notify();
                }
            })
            .ok();
        });
        let worker_cancel = cancel.clone();
        let read = cx.background_spawn(crate::threading::guarded_read(async move {
            let stamp = match stamp_job {
                Some(job) => Some(job(&worker_cancel)?),
                None => None,
            };
            if stamp.is_some() && stamp == cached_stamp {
                return anyhow::Ok(Loaded { items: None, stamp });
            }
            let items = read_job(&worker_cancel)?;
            anyhow::Ok(Loaded { items: Some(items), stamp })
        }));
        self.load_task = cx.spawn(async move |this, cx| {
            let result = read.await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(loaded) => {
                        this.is_loading = false;
                        this.is_loading_visible = false;
                        match loaded.items {
                            Some(items) => this.set_items(items, loaded.stamp, cx),
                            None => cx.notify(),
                        }
                    }
                    Err(error) if sgd_core::is_cancelled(&error) => {}
                    Err(error) => this.failed(&error, cx),
                }
            })
            .ok();
        });
        cx.notify();
    }

    /// Reads the rows again where the last read found the repository busy.
    pub fn read_again_if_busy(&mut self, cx: &mut Context<Self>) {
        if self.was_busy && !self.is_loading {
            self.reload(cx);
        }
    }

    fn failed(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        self.was_busy = sgd_core::busy(error).is_some();
        if self.was_busy {
            cx.emit(SelectorEvent::ReadBusy);
        }
        self.error = Some(OperationError::from_error(error, None).summary);
        self.is_loading = false;
        self.is_loading_visible = false;
        cx.notify();
    }

    pub fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let last = self.visible.len() as isize - 1;
        let index = match self.highlighted_index() {
            None => {
                if delta > 0 {
                    0
                } else {
                    last
                }
            }
            Some(index) => (index as isize + delta).clamp(0, last),
        };
        self.highlight_chosen = true;
        self.highlighted = Some(self.visible[index as usize].clone());
        cx.notify();
    }

    pub fn move_to_edge(&mut self, last: bool, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        self.highlight_chosen = true;
        self.highlighted = Some(self.visible[if last { self.visible.len() - 1 } else { 0 }].clone());
        cx.notify();
    }

    /// Accepts `item` (or the highlighted row): the flyout closes, then the owner gets the row.
    pub fn accept(this: &Entity<Self>, item: Option<Arc<T>>, cx: &mut App) {
        let (chosen, accept) = this.update(cx, |this, cx| {
            let chosen = item.or_else(|| this.highlighted.clone()).filter(|chosen| Self::item_of(chosen).is_enabled);
            if chosen.is_some() {
                cx.emit(SelectorEvent::CloseRequested);
            }
            (chosen, this.source.accept.clone())
        });
        if let Some(chosen) = chosen {
            accept(chosen, cx);
        }
    }

    fn apply_filter(&mut self, key: Option<String>) {
        self.visible = SelectorFilter::apply(&self.items, Some(&self.filter), |item| Self::item_of(item));
        let mut highlight: Option<Arc<T>> = None;
        if let Some(key) = key {
            highlight = self.visible.iter().find(|item| Self::item_of(item).key == key).cloned();
        }
        if highlight.is_none() && self.filter.trim().is_empty() {
            highlight = self.visible.iter().find(|item| Self::item_of(item).is_current).cloned();
        }
        self.highlighted = highlight
            .or_else(|| self.visible.iter().find(|item| Self::item_of(item).is_enabled).cloned())
            .or_else(|| self.visible.first().cloned());
    }
}
