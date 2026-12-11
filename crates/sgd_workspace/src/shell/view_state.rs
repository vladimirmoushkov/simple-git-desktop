//! Port of `Shell/ViewState.cs`.
//!
//! What a list or the comparison shows instead of content: a centered message with at most one action. Loading is
//! shown only after `PROGRESS_DELAY` (150 ms) so short reads do not flash. UI thread.
//!
//! Deviations: an entity (`Entity<ViewState>`), whose owner creates it with `cx.new(|_| ViewState::new())`; the C#
//! `ICommand` action is a `Handler`; `RelayCommand` is not needed (a closure is the command). Only a change that a view
//! would draw notifies, so re-applying the same state draws no frame.

use std::time::Duration;

use gpui::{Context, SharedString, Task};

use crate::Handler;
use crate::operations::PROGRESS_DELAY;

/// C#: `ViewStateKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewStateKind {
    #[default]
    Content,
    Loading,
    Empty,
    Error,
}

/// C#: `ViewState`.
#[derive(Default)]
pub struct ViewState {
    kind: ViewStateKind,
    message: SharedString,
    action_label: Option<SharedString>,
    action: Option<Handler>,
    loading_elapsed: bool,
    generation: u64,
    timer: Option<Task<()>>,
}

impl ViewState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn kind(&self) -> ViewStateKind {
        self.kind
    }

    pub fn message(&self) -> &SharedString {
        &self.message
    }

    pub fn action_label(&self) -> Option<&SharedString> {
        self.action_label.as_ref()
    }

    pub fn action(&self) -> Option<&Handler> {
        self.action.as_ref()
    }

    pub fn has_action(&self) -> bool {
        self.action_label.is_some() && self.action.is_some()
    }

    pub fn is_error(&self) -> bool {
        self.kind == ViewStateKind::Error
    }

    /// The overlay is shown: an empty or error message, or loading that has lasted 150 ms.
    pub fn is_visible(&self) -> bool {
        matches!(self.kind, ViewStateKind::Empty | ViewStateKind::Error)
            || self.kind == ViewStateKind::Loading && self.loading_elapsed
    }

    pub fn show_content(&mut self, cx: &mut Context<Self>) {
        self.apply(ViewStateKind::Content, SharedString::default(), None, None, cx);
    }

    pub fn show_loading(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_loading_after(message, PROGRESS_DELAY, cx);
    }

    fn show_loading_after(&mut self, message: impl Into<SharedString>, delay: Duration, cx: &mut Context<Self>) {
        let message = message.into();
        if self.kind == ViewStateKind::Loading {
            if self.message != message {
                self.message = message;
                if self.is_visible() {
                    cx.notify();
                }
            }
            return;
        }
        self.apply(ViewStateKind::Loading, message, None, None, cx);
        let generation = self.generation;
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| {
                if generation != this.generation || this.kind != ViewStateKind::Loading {
                    return;
                }
                this.loading_elapsed = true;
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn show_empty(
        &mut self,
        message: impl Into<SharedString>,
        action_label: Option<SharedString>,
        action: Option<Handler>,
        cx: &mut Context<Self>,
    ) {
        self.apply(ViewStateKind::Empty, message.into(), action_label, action, cx);
    }

    pub fn show_error(
        &mut self,
        message: impl Into<SharedString>,
        action_label: Option<SharedString>,
        action: Option<Handler>,
        cx: &mut Context<Self>,
    ) {
        self.apply(ViewStateKind::Error, message.into(), action_label, action, cx);
    }

    fn apply(
        &mut self,
        kind: ViewStateKind,
        message: SharedString,
        action_label: Option<SharedString>,
        action: Option<Handler>,
        cx: &mut Context<Self>,
    ) {
        self.generation += 1;
        self.timer = None;
        let was_visible = self.is_visible();
        let drawn_before = (self.kind, self.message.clone(), self.action_label.clone(), self.action.is_some());
        self.loading_elapsed = false;
        self.kind = kind;
        self.message = message;
        self.action_label = action_label;
        self.action = action;
        let drawn_after = (self.kind, self.message.clone(), self.action_label.clone(), self.action.is_some());
        // A hidden state that changes (content to a loading message not yet shown) draws nothing.
        if was_visible != self.is_visible() || self.is_visible() && drawn_before != drawn_after {
            cx.notify();
        }
    }
}
