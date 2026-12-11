//! Port of the read side of `Workflow/StashWorkflow.cs`: the repository's stash list, read after an open and after
//! every refresh (stashes belong to the repository, so one made in another worktree or a terminal shows after a
//! refresh), off the first-frame path.
//!
//! Deviation: only `Opened`, `Read` and `Entries`; the stash pane, its detail and the stash writes are a later port
//! (they wait for Core's stash work).

use std::rc::Rc;

use gpui::{AppContext as _, Context, Task};
use sgd_core::StashEntry;

use super::WorkspaceSession;

/// C#: `StashWorkflow` (read side).
#[derive(Default)]
pub struct StashWorkflow {
    entries: Vec<StashEntry>,
    session: Option<Rc<WorkspaceSession>>,
    read_task: Option<Task<()>>,
    reading: bool,
}

impl StashWorkflow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[StashEntry] {
        &self.entries
    }

    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// A read is in flight.
    pub fn is_reading(&self) -> bool {
        self.reading
    }

    /// Another checkout was opened: the previous repository's stashes go at once.
    pub fn opened(&mut self, session: Option<Rc<WorkspaceSession>>, cx: &mut Context<Self>) {
        self.session = session;
        self.read_task = None;
        self.reading = false;
        if !self.entries.is_empty() {
            self.entries.clear();
            cx.notify();
        }
    }

    /// Reads the stash list of `session` in the background (latest wins).
    pub fn read(&mut self, session: Rc<WorkspaceSession>, cx: &mut Context<Self>) {
        let (git, location) = (session.git.clone(), session.location.clone());
        self.session = Some(session);
        self.reading = true;
        self.read_task = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { git.stashes(&location) }).await;
            crate::latency::draw_main_soon();
            this.update(cx, |this, cx| {
                this.reading = false;
                match result {
                    Ok(entries) => {
                        if entries != this.entries {
                            this.entries = entries;
                            cx.notify();
                        }
                    }
                    Err(error) => log::warn!("reading the stashes failed: {error:#}"),
                }
            })
            .ok();
        }));
    }
}
