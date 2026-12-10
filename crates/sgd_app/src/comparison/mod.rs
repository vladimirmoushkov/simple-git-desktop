//! The comparison pane: header (file name, folder, +/- counts), toolbar and the drawn diff (Split and Unified).
//! Ports `Desktop/Views/ComparisonPane.axaml`, `Desktop/Controls/DiffView.cs` and `Workspace/Comparison/*`.
//!
//! Owner: the diff agent. The shell only calls the public API below (`new`, `show`, `clear`) and subscribes to
//! `ComparisonEvent`; keep those signatures stable.

use gpui::{Context, EventEmitter, IntoElement, Render, Window, div, prelude::*};
use sgd_core::{DiffRequest, Git, RepositoryLocation};

use crate::palette::Palette;

/// Emitted when a requested diff is on screen, for the timing trace.
#[derive(Debug, Clone)]
pub enum ComparisonEvent {
    /// The first rows of `request` were drawn.
    Shown { request: DiffRequest, rows: usize },
    /// Reading or building the diff failed.
    Failed { request: DiffRequest, message: String },
}

pub struct ComparisonPane {
    git: Git,
    request: Option<(RepositoryLocation, DiffRequest)>,
}

impl EventEmitter<ComparisonEvent> for ComparisonPane {}

impl ComparisonPane {
    pub fn new(git: Git, _cx: &mut Context<Self>) -> Self {
        ComparisonPane { git, request: None }
    }

    /// Shows the diff for `request`. Reads run in the background; the latest call wins.
    pub fn show(&mut self, location: RepositoryLocation, request: DiffRequest, cx: &mut Context<Self>) {
        let _ = &self.git;
        self.request = Some((location, request));
        cx.notify();
    }

    /// Nothing selected: the empty state.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.request = None;
        cx.notify();
    }
}

impl Render for ComparisonPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let text = match &self.request {
            Some((_, request)) => request.path.clone(),
            None => "Select a file to see its changes".to_string(),
        };
        div().size_full().bg(palette.surface_bg).text_color(palette.text_muted).p_4().child(text)
    }
}
