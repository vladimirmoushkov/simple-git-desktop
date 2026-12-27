//! Port of `Shell/SyncCardViewModel.cs`: the commits card of the sync button's primary segment: when it opens and
//! closes, and what it shows.
//!
//! - It opens when the pointer has rested on the primary segment for `HOVER_DELAY`, or keyboard focus has been on it
//!   for `FOCUS_DELAY`. It stays open while the pointer is over the segment or the card, or keyboard focus is on the
//!   segment, and closes `CLOSE_DELAY` after none of these holds.
//! - `dismiss` closes it at once (Escape, a click anywhere, the window losing activation, a click on the segment, which
//!   still runs the verb); it does not reopen until the pointer has left the segment or focus has left it. The menu and
//!   the card are never open together (`menu_opened`).
//! - What it shows comes from `SyncCardRules`. Opening reads the commits off the UI thread through `SyncCardReads`
//!   (cached by HEAD and upstream); the latest read wins; after `READING_DELAY` without them the card says "Reading
//!   commits…", and a failed read is one muted line. While it is open a status refresh (`update`) checks the cache
//!   again; while it is closed nothing is read.
//!
//! The view forwards pointer, focus and dismiss events and reads `is_open` and `content`. Deviations: the reader gets
//! the session's Git and location (a session is not `Send`); the delays are GPUI tasks that a new start replaces (C#:
//! `Delay`); the generation comes from the workspace controller entity.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, Entity, EventEmitter, Task};
use sgd_core::{Cancel, Git, RepositoryLocation, RepositoryStatus};

use crate::header::{
    SyncCardContent, SyncCardData, SyncCardKind, SyncCardNeeds, SyncCardReads, SyncCardRules, SyncState,
};
use crate::settings::PathKeys;
use crate::workflow::{WorkspaceController, WorkspaceSession};

/// Reads the card's commits for a checkout (`SyncCardReads::read`; tests pass their own).
pub type SyncCardReader =
    Arc<dyn Fn(&Git, &RepositoryLocation, SyncCardNeeds, u64, &Cancel) -> anyhow::Result<SyncCardData> + Send + Sync>;

pub const HOVER_DELAY: Duration = Duration::from_millis(350);
pub const FOCUS_DELAY: Duration = Duration::from_millis(600);
pub const CLOSE_DELAY: Duration = Duration::from_millis(150);
pub const READING_DELAY: Duration = Duration::from_millis(150);

/// The pointer that arrives on the segment this soon after the menu closed was handed back by the menu (where the
/// menu's overlay held it), not a visit: the card opens only after it leaves and comes back. Focus the menu hands back
/// is not reported as keyboard focus at all (the view knows when it does that).
pub const MENU_RETURN: Duration = Duration::from_millis(250);

/// The card opened (true) or closed (false); the view closes the menu and watches the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncCardEvent {
    Opened(bool),
}

#[derive(Clone, Copy)]
enum Delay {
    HoverOpen,
    FocusOpen,
    Close,
    ReadingNote,
}

/// C#: `SyncCardViewModel`.
pub struct SyncCardViewModel {
    workspace: Entity<WorkspaceController>,
    reads: Arc<SyncCardReads>,
    read: SyncCardReader,
    session: Option<Rc<WorkspaceSession>>,
    state: SyncState,
    data: Option<SyncCardData>,
    data_current: bool,
    is_open: bool,
    over_button: bool,
    over_card: bool,
    focus_on_button: bool,
    hover_suppressed: bool,
    focus_suppressed: bool,
    menu_open: bool,
    pointer_return: Option<Instant>,
    reading: bool,
    show_reading: bool,
    failed: bool,
    /// The last reading found the repository busy: it is read again with the next refresh.
    was_busy: bool,
    content: SyncCardContent,
    request: Option<Task<()>>,
    cancel: Option<Cancel>,
    delays: [Option<Task<()>>; 4],
}

impl EventEmitter<SyncCardEvent> for SyncCardViewModel {}

impl SyncCardViewModel {
    /// `read`: `None` reads through `reads`.
    pub fn new(workspace: Entity<WorkspaceController>, read: Option<SyncCardReader>) -> Self {
        let reads = Arc::new(SyncCardReads::new());
        let read = read.unwrap_or_else(|| {
            let reads = reads.clone();
            Arc::new(move |git, location, needs, generation, cancel| {
                reads.read(git, location, needs, generation, cancel)
            })
        });
        Self {
            workspace,
            reads,
            read,
            session: None,
            state: SyncState::hidden(),
            data: None,
            data_current: false,
            is_open: false,
            over_button: false,
            over_card: false,
            focus_on_button: false,
            hover_suppressed: false,
            focus_suppressed: false,
            menu_open: false,
            pointer_return: None,
            reading: false,
            show_reading: false,
            failed: false,
            was_busy: false,
            content: SyncCardContent::empty(),
            request: None,
            cancel: None,
            delays: [None, None, None, None],
        }
    }

    /// The Git reads and their cache (the default reader).
    pub fn reads(&self) -> &Arc<SyncCardReads> {
        &self.reads
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    pub fn content(&self) -> &SyncCardContent {
        &self.content
    }

    /// A read is running for the open card.
    pub fn is_reading(&self) -> bool {
        self.reading
    }

    fn can_show(&self) -> bool {
        self.state.card != SyncCardKind::Hidden && self.session.is_some() && !self.menu_open
    }

    fn kept_open(&self) -> bool {
        self.over_button || self.over_card || self.focus_on_button
    }

    // ------------------------------------------------------------------ input from the view

    pub fn pointer_entered_button(&mut self, cx: &mut Context<Self>) {
        self.over_button = true;
        self.stop(Delay::Close);
        // Where the menu took the pointer (an overlay), it comes back to the segment when the menu closes: not a visit.
        if self.menu_hands_back(cx) {
            self.hover_suppressed = true;
        }
        if !self.is_open && !self.hover_suppressed && self.can_show() {
            self.start(Delay::HoverOpen, HOVER_DELAY, cx, |this, cx| this.show(cx));
        }
    }

    pub fn pointer_exited_button(&mut self, cx: &mut Context<Self>) {
        self.over_button = false;
        self.hover_suppressed = false;
        self.stop(Delay::HoverOpen);
        self.close_later(cx);
    }

    pub fn pointer_entered_card(&mut self) {
        self.over_card = true;
        self.stop(Delay::Close);
    }

    pub fn pointer_exited_card(&mut self, cx: &mut Context<Self>) {
        self.over_card = false;
        self.close_later(cx);
    }

    /// Keyboard focus (not a click, and not focus the closing menu handed back) arrived on the primary segment.
    pub fn keyboard_focus_entered(&mut self, cx: &mut Context<Self>) {
        self.focus_on_button = true;
        self.stop(Delay::Close);
        if !self.is_open && !self.focus_suppressed && self.can_show() {
            self.start(Delay::FocusOpen, FOCUS_DELAY, cx, |this, cx| this.show(cx));
        }
    }

    pub fn keyboard_focus_left(&mut self, cx: &mut Context<Self>) {
        self.focus_on_button = false;
        self.focus_suppressed = false;
        self.stop(Delay::FocusOpen);
        self.close_later(cx);
    }

    /// Closes the card now: Escape, a click anywhere (including the segment itself, whose click still runs the verb),
    /// or the window losing activation. It reopens only after the pointer or focus has left the segment and come back.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.hover_suppressed = self.over_button;
        self.focus_suppressed = self.focus_on_button;
        self.stop(Delay::HoverOpen);
        self.stop(Delay::FocusOpen);
        self.close(cx);
    }

    /// The sync menu opened: the card closes and stays closed while the menu is open.
    pub fn menu_opened(&mut self, cx: &mut Context<Self>) {
        self.menu_open = true;
        self.stop(Delay::HoverOpen);
        self.stop(Delay::FocusOpen);
        self.close(cx);
    }

    pub fn menu_closed(&mut self, cx: &mut Context<Self>) {
        self.menu_open = false;
        self.pointer_return = Some(cx.background_executor().now());
        self.hover_suppressed = self.over_button;
    }

    /// The pointer's first arrival within `MENU_RETURN` after the menu closed (used up either way).
    fn menu_hands_back(&mut self, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        self.pointer_return.take().is_some_and(|closed| now.saturating_duration_since(closed) < MENU_RETURN)
    }

    /// The session (a status refresh replaces it) or the sync state changed. An open card shows the new status at once
    /// and checks its commits again (the cache answers when HEAD and the upstream did not move); a closed card reads
    /// nothing.
    pub fn update(&mut self, session: Option<Rc<WorkspaceSession>>, state: SyncState, cx: &mut Context<Self>) {
        let same = match (&session, &self.session) {
            (Some(new), Some(old)) => PathKeys::same(
                Some(&new.location.git_directory.to_string_lossy()),
                Some(&old.location.git_directory.to_string_lossy()),
            ),
            _ => false,
        };
        if !same {
            self.data = None;
            self.failed = false;
        }
        self.session = session;
        self.state = state;
        if !self.can_show() {
            self.stop(Delay::HoverOpen);
            self.stop(Delay::FocusOpen);
            self.close(cx);
            return;
        }
        if self.is_open {
            self.load(cx);
        }
    }

    /// A refresh is done: an open card whose reading found the repository busy reads again.
    pub fn read_again_if_busy(&mut self, cx: &mut Context<Self>) {
        if self.was_busy && self.is_open && !self.reading {
            self.load(cx);
        }
    }

    // ------------------------------------------------------------------ open, close, read

    fn show(&mut self, cx: &mut Context<Self>) {
        self.stop(Delay::HoverOpen);
        self.stop(Delay::FocusOpen);
        if self.is_open || !self.can_show() {
            return;
        }
        self.load(cx);
        self.set_open(true, cx);
    }

    /// Closes after `CLOSE_DELAY` unless the pointer or keyboard focus keeps the card open meanwhile.
    fn close_later(&mut self, cx: &mut Context<Self>) {
        if !self.is_open || self.kept_open() {
            return;
        }
        self.start(Delay::Close, CLOSE_DELAY, cx, |this, cx| {
            if !this.kept_open() {
                this.close(cx);
            }
        });
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.stop(Delay::Close);
        self.stop(Delay::ReadingNote);
        self.cancel_read();
        self.reading = false;
        self.show_reading = false;
        self.over_card = false;
        self.set_open(false, cx);
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.is_open != open {
            self.is_open = open;
            cx.emit(SyncCardEvent::Opened(open));
            cx.notify();
        }
    }

    fn cancel_read(&mut self) {
        self.request = None;
        if let Some(cancel) = self.cancel.take() {
            std::thread::spawn(move || cancel.cancel());
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        let needs = SyncCardRules::needs_of(self.state.card);
        if needs == SyncCardNeeds::NONE {
            self.cancel_read();
            self.reading = false;
            self.show_reading = false;
            self.stop(Delay::ReadingNote);
            self.rebuild(cx);
            return;
        }
        self.cancel_read();
        let cancel = Cancel::new();
        self.cancel = Some(cancel.clone());
        self.reading = true;
        self.data_current = false;
        if !self.show_reading {
            self.start(Delay::ReadingNote, READING_DELAY, cx, |this, cx| {
                if !this.reading {
                    return;
                }
                this.show_reading = true;
                this.rebuild(cx);
            });
        }
        self.rebuild(cx);
        let generation = self.workspace.read(cx).generation();
        let (git, location) = (session.git.clone(), session.location.clone());
        let read = self.read.clone();
        let seam = self.workspace.read(cx).busy_readings();
        self.was_busy = false;
        let job = cx.background_spawn({
            let cancel = cancel.clone();
            crate::threading::guarded_read(async move {
                seam.check("card")?;
                read(&git, &location, needs, generation, &cancel)
            })
        });
        self.request = Some(cx.spawn(async move |this, cx| {
            let result = job.await;
            if cancel.is_cancelled() {
                return;
            }
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                if !this.same_checkout(&session) {
                    return;
                }
                match result {
                    Ok(data) => {
                        this.data = Some(data);
                        this.data_current = true;
                        this.failed = false;
                    }
                    // Never an error from a hover: one muted line says the commits could not be read.
                    Err(error) => {
                        if sgd_core::is_cancelled(&error) {
                            return;
                        }
                        log::debug!("reading the sync card failed: {error:#}");
                        if sgd_core::busy(&error).is_some() {
                            // (what fits the status stays; else the rows go on saying that they are read)
                            this.was_busy = true;
                            this.failed = false;
                            this.reading = false;
                            this.stop(Delay::ReadingNote);
                            this.show_reading = true;
                            this.rebuild(cx);
                            this.workspace.update(cx, |workspace, cx| workspace.read_again_later(cx));
                            return;
                        }
                        this.failed = true;
                    }
                }
                this.finished(cx);
            })
            .ok();
        }));
    }

    fn finished(&mut self, cx: &mut Context<Self>) {
        self.reading = false;
        self.show_reading = false;
        self.stop(Delay::ReadingNote);
        self.rebuild(cx);
    }

    fn same_checkout(&self, session: &WorkspaceSession) -> bool {
        self.session.as_ref().is_some_and(|current| {
            PathKeys::same(
                Some(&current.location.git_directory.to_string_lossy()),
                Some(&session.location.git_directory.to_string_lossy()),
            )
        })
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        // The headers always follow the status. Commits from an earlier read show while a new read checks them only if
        // they still fit the status (same HEAD, same counts), so a reopened card over an unchanged branch is complete
        // at once and a changed one never shows stale rows; the read's own answer always shows.
        let needs = SyncCardRules::needs_of(self.state.card);
        let session = self.session.clone();
        let status = session.as_ref().map(|session| &session.status);
        let data = self.data.as_ref().filter(|data| {
            data.covers(needs) && (self.data_current || status.is_some_and(|status| fits(data, needs, status)))
        });
        let content = SyncCardRules::build(
            &self.state,
            status,
            self.state.is_worktree,
            data,
            self.show_reading,
            self.failed && !self.reading,
            chrono::Utc::now(),
        );
        if content != self.content {
            self.content = content;
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ delays

    /// One pending action after a delay, on the UI thread; starting or stopping it drops the previous one.
    fn start(
        &mut self,
        delay: Delay,
        due: Duration,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        self.delays[delay as usize] = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(due).await;
            this.update(cx, |this, cx| {
                this.delays[delay as usize] = None;
                action(this, cx);
            })
            .ok();
        }));
    }

    fn stop(&mut self, delay: Delay) {
        self.delays[delay as usize] = None;
    }
}

fn fits(data: &SyncCardData, needs: SyncCardNeeds, status: &RepositoryStatus) -> bool {
    data.tips.as_ref().and_then(|tips| tips.head.as_ref()) == status.head.as_ref()
        && (!needs.has(SyncCardNeeds::OUTGOING)
            || data.outgoing.as_ref().map(|range| range.count) == Some(status.ahead as usize))
        && (!needs.has(SyncCardNeeds::INCOMING)
            || data.incoming.as_ref().map(|range| range.count) == Some(status.behind as usize))
}
