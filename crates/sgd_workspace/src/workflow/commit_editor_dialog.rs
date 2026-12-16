//! Port of `Workflow/CommitEditorDialog.cs`.
//!
//! The expanded commit editor over the window: Write edits the same draft as the composer (no separate Apply, so
//! nothing is lost on Close or Esc); Preview renders the Markdown read-only, parsed off the UI thread. The primary
//! button commits ("Commit 3 files") and follows the composer's enable rule; Close keeps the text. If the checkout
//! changes while it is open, the text keeps going to the checkout it was opened for.
//!
//! Deviations: the dialog follows the composer's `ComposerEvent`s instead of its property changes; reads that take
//! the composer's state take `cx: &App`.

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Subscription, Task};
use sgd_core::Cancel;

use super::{CommitMarkdown, MarkdownBlock};
use crate::dialogs::{DialogEvent, DialogModel, DialogState};
use crate::settings::PathKeys;
use crate::shell::{ComposerEvent, ComposerViewModel};

/// C#: `CommitEditorDialog`.
pub struct CommitEditorDialog {
    state: DialogState,
    composer: Entity<ComposerViewModel>,
    key: Option<String>,
    detached_text: String,
    is_preview: bool,
    preview: Vec<MarkdownBlock>,
    is_rendering: bool,
    render_cancel: Option<Cancel>,
    render_generation: u64,
    render_task: Option<Task<()>>,
    subscriptions: Vec<Subscription>,
}

impl CommitEditorDialog {
    pub fn new(composer: Entity<ComposerViewModel>, cx: &mut Context<Self>) -> Self {
        let (key, text, primary) = {
            let composer = composer.read(cx);
            (composer.draft_key().map(str::to_string), composer.message().to_string(), composer.commit_files_text(cx))
        };
        let mut state = DialogState::new("Commit message");
        state.width = 720.0;
        state.cancel_text = Some("Close".into());
        state.primary_text = primary.into();
        let subscriptions = vec![cx.subscribe(&composer, |this, _, event: &ComposerEvent, cx| match event {
            ComposerEvent::MessageChanged | ComposerEvent::DraftKeyChanged => cx.notify(),
            ComposerEvent::CommitStateChanged => {
                this.state.primary_text = this.composer.read(cx).commit_files_text(cx).into();
                cx.notify();
            }
            _ => {}
        })];
        Self {
            state,
            composer,
            key,
            detached_text: text,
            is_preview: false,
            preview: Vec::new(),
            is_rendering: false,
            render_cancel: None,
            render_generation: 0,
            render_task: None,
            subscriptions,
        }
    }

    /// Still editing the open checkout's draft (the composer shows the same text).
    fn is_attached(&self, cx: &App) -> bool {
        match (&self.key, self.composer.read(cx).draft_key()) {
            (Some(key), Some(current)) => PathKeys::same(Some(key), Some(current)),
            _ => false,
        }
    }

    pub fn text(&self, cx: &App) -> String {
        if self.is_attached(cx) { self.composer.read(cx).message().to_string() } else { self.detached_text.clone() }
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.is_attached(cx) {
            self.composer.update(cx, |composer, cx| composer.set_message(text, cx));
        } else if self.detached_text != text {
            self.detached_text = text.to_string();
            if let Some(key) = self.key.clone() {
                self.composer.update(cx, |composer, cx| composer.store_draft(&key, text, false, cx));
            }
            cx.notify();
        }
        if self.is_preview {
            self.render(cx);
        }
    }

    pub fn is_preview(&self) -> bool {
        self.is_preview
    }

    pub fn is_write(&self) -> bool {
        !self.is_preview
    }

    pub fn set_preview(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.is_preview == value {
            return;
        }
        self.is_preview = value;
        cx.notify();
        if value {
            self.render(cx);
        }
    }

    pub fn set_write(&mut self, value: bool, cx: &mut Context<Self>) {
        self.set_preview(!value, cx);
    }

    /// The rendered preview (read-only; the source text is never rewritten).
    pub fn preview(&self) -> &[MarkdownBlock] {
        &self.preview
    }

    pub fn is_rendering(&self) -> bool {
        self.is_rendering
    }

    pub fn is_preview_empty(&self) -> bool {
        self.preview.is_empty() && !self.is_rendering
    }

    /// "Summary 46 / 72 · 1 file staged".
    pub fn hint(&self, cx: &App) -> String {
        let composer = self.composer.read(cx);
        format!("{} · {}", composer.summary_hint(), composer.staged_hint(cx))
    }

    pub fn is_summary_long(&self, cx: &App) -> bool {
        self.composer.read(cx).is_summary_long()
    }

    /// Why Commit is disabled, shown in the footer (`None` when it can commit).
    pub fn blocked_reason(&self, cx: &App) -> Option<String> {
        if self.is_attached(cx) {
            self.composer.read(cx).commit_blocked_reason(cx)
        } else {
            Some("The open checkout changed; this text was kept as its draft".to_string())
        }
    }

    fn render(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if let Some(previous) = self.render_cancel.take() {
            previous.cancel();
        }
        let cancel = Cancel::new();
        self.render_cancel = Some(cancel.clone());
        self.render_generation += 1;
        let generation = self.render_generation;
        self.is_rendering = true;
        cx.notify();
        let work = cx.background_spawn(crate::threading::caught(async move {
            CommitMarkdown::parse_cancellable(&text, &|| cancel.is_cancelled())
        }));
        self.render_task = Some(cx.spawn(async move |this, cx| {
            let blocks = work.await;
            this.update(cx, |this, cx| {
                if generation != this.render_generation {
                    return;
                }
                match blocks {
                    Ok(Some(blocks)) => {
                        this.preview = blocks;
                        this.is_rendering = false;
                        cx.notify();
                    }
                    // Cancelled: a newer render is on its way.
                    Ok(None) => {}
                    // A preview that panicked is not an empty or an old one: it is cleared and the error shows.
                    Err(error) => {
                        this.preview = Default::default();
                        this.is_rendering = false;
                        this.state.error = Some(crate::operations::OperationError::headline(&error.to_string()));
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }
}

impl EventEmitter<DialogEvent> for CommitEditorDialog {}

impl DialogModel for CommitEditorDialog {
    fn dialog(&self) -> &DialogState {
        &self.state
    }

    fn dialog_mut(&mut self) -> &mut DialogState {
        &mut self.state
    }

    fn can_accept(&self, cx: &App) -> bool {
        !self.state.is_busy() && self.is_attached(cx) && self.composer.read(cx).can_commit(cx)
    }

    fn on_closed(&mut self, _accepted: bool, _cx: &mut Context<Self>) {
        if let Some(render) = self.render_cancel.take() {
            render.cancel();
        }
        self.render_task = None;
        self.subscriptions.clear();
    }
}
