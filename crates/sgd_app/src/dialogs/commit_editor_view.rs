//! The body of the expanded commit editor: Write and Preview segments, the message in the code font, the read-only
//! Markdown preview, and the summary hint. Port of `Views/Dialogs/CommitEditorView.axaml(.cs)`. The host provides the
//! title, Close and Commit; Primary+Enter commits from anywhere in the body.
//!
//! Accessibility (C#'s names): the segments are radio buttons "Write" and "Preview", the box is "Commit message", the
//! preview a document "Commit message preview" whose value is the message; the hint and the blocked reason are text.

use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, Focusable as _, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, StyledText,
    Subscription, TextRun, Window, actions, div, prelude::*, px,
};
use sgd_workspace::dialogs::DialogActions as _;
use sgd_workspace::workflow::{CommitEditorDialog, MarkdownBlock, MarkdownBlockKind, MarkdownRun};

use crate::assets::{MONO_FONT, UI_FONT};
use crate::controls::a11y::{self, A11y, AccessibleExt as _};
use crate::controls::button::{Press, ring_visible};
use crate::controls::text_area::AreaHeight;
use crate::controls::{TextArea, TextAreaEvent};
use crate::palette::Palette;

actions!(sg_commit_editor, [Commit]);

/// Primary+Enter commits, and squashes in the squash dialog (Ctrl on Windows and Linux, Cmd on macOS).
pub fn bind_keys(cx: &mut gpui::App) {
    let primary = if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" };
    cx.bind_keys([gpui::KeyBinding::new(primary, Commit, Some("SgCommitEditor"))]);
}

pub struct CommitEditorView {
    dialog: Entity<CommitEditorDialog>,
    area: Entity<TextArea>,
    /// The Write and Preview segments, each a tab stop (the preview itself keeps `preview`).
    segments: [FocusHandle; 2],
    preview: FocusHandle,
    preview_scroll: gpui::ScrollHandle,
    was_preview: bool,
    _subscriptions: Vec<Subscription>,
}

impl CommitEditorView {
    pub fn new(dialog: Entity<CommitEditorDialog>, cx: &mut Context<Self>) -> Self {
        let area = cx.new(|cx| {
            TextArea::new("Commit message", "Summary on the first line, then a blank line and the details", cx)
                .mono()
                .padding(10., 8.)
                .height(AreaHeight::Fill)
        });
        let subscriptions = vec![
            cx.observe(&dialog, |_, _, cx| cx.notify()),
            cx.subscribe(&area, |this, area, _: &TextAreaEvent, cx| {
                let text = area.read(cx).text().to_string();
                this.dialog.update(cx, |dialog, cx| dialog.set_text(&text, cx));
            }),
        ];
        Self {
            dialog,
            area,
            preview: cx.focus_handle().tab_stop(true),
            segments: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            preview_scroll: gpui::ScrollHandle::new(),
            was_preview: false,
            _subscriptions: subscriptions,
        }
    }

    /// The message box, or the preview when that is what shows.
    pub fn first_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        if self.dialog.read(cx).is_preview() {
            Some(self.preview.clone())
        } else {
            Some(self.area.read(cx).focus_handle(cx))
        }
    }

    fn commit(&mut self, _: &Commit, _window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.read(cx).can_accept(cx) {
            self.dialog.accept(cx);
        }
    }

    fn set_preview(&mut self, preview: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog.update(cx, |dialog, cx| dialog.set_preview(preview, cx));
        // Keep keyboard focus in the visible part.
        if preview {
            window.focus(&self.preview, cx);
        } else {
            let handle = self.area.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }
}

use sgd_workspace::dialogs::DialogModel as _;

impl Render for CommitEditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *Palette::get(cx);
        let (text, is_preview, hint, long, blocked, blocks, preview_empty, busy) = {
            let dialog = self.dialog.read(cx);
            (
                dialog.text(cx),
                dialog.is_preview(),
                dialog.hint(cx),
                dialog.is_summary_long(cx),
                dialog.blocked_reason(cx),
                dialog.preview().to_vec(),
                dialog.is_preview_empty(),
                dialog.dialog().is_busy(),
            )
        };
        self.area.update(cx, |area, cx| {
            area.sync_text(&text, cx);
            area.set_disabled(busy, cx);
        });
        if self.was_preview != is_preview {
            // A change made elsewhere (not by the segments): focus follows the visible part only when it was inside.
            self.was_preview = is_preview;
        }
        let preview_focus = self.preview.clone().tab_stop(is_preview);
        let segment = |id: &'static str,
                       label: &'static str,
                       tip: &'static str,
                       selected: bool,
                       preview: bool,
                       focus: &FocusHandle| {
            let ring = ring_visible(focus, window, cx);
            let target = preview;
            div()
                .id(id)
                .a11y(A11y::radio(label, selected))
                .track_focus(focus)
                .flex()
                .items_center()
                .justify_center()
                .h(px(24.))
                .px(px(10.))
                .rounded(px(4.))
                .text_size(px(13.))
                .cursor_pointer()
                .tooltip(crate::kit::tip(tip))
                .when(selected, |d| d.bg(palette.surface_bg).text_color(palette.accent))
                .when(!selected, |d| {
                    d.text_color(palette.text_muted).hover(move |s| s.bg(palette.row_hover).text_color(palette.text))
                })
                .on_click(cx.listener(move |this, _, window, cx| this.set_preview(target, window, cx)))
                .child(label)
                .relative()
                .on_action(cx.listener(move |this, _: &Press, window, cx| this.set_preview(target, window, cx)))
                .key_context("SgButton")
                .when(ring, |d| {
                    let line = div().size_full().rounded(px(4.)).border(px(1.5)).border_color(palette.focus_ring);
                    d.child(div().absolute().top_0().left_0().size_full().child(line)).child(crate::kit::reveal())
                })
        };
        let preview_frame = {
            let focused = preview_focus.is_focused(window);
            div()
                .id("commit-preview")
                .a11y(A11y::new(gpui::Role::Document, "Commit message preview").value(text.clone()).read_only(true))
                .track_focus(&preview_focus)
                .relative()
                .size_full()
                .rounded(px(6.))
                .bg(palette.surface_bg)
                .border_1()
                .border_color(if focused { palette.focus_ring } else { palette.line })
                .children(focused.then(crate::kit::reveal))
                .child(
                    div()
                        .id("commit-preview-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.preview_scroll)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .px(px(14.))
                                .py(px(10.))
                                .children(blocks.iter().map(|block| render_block(block, &palette, window))),
                        ),
                )
                .when(preview_empty, |frame| {
                    frame.child(
                        div()
                            .absolute()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .child(a11y::text("preview-empty", "Nothing to preview")),
                    )
                })
        };
        div()
            .key_context("SgCommitEditor")
            .on_action(cx.listener(Self::commit))
            .h(px(330.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .mb(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .child(a11y::text("markdown", "Markdown")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .p(px(2.))
                            .rounded(px(6.))
                            .bg(palette.panel_alt_bg)
                            .child(segment(
                                "segment-write",
                                "Write",
                                "Edit the message",
                                !is_preview,
                                false,
                                &self.segments[0],
                            ))
                            .child(segment(
                                "segment-preview",
                                "Preview",
                                "Show the Markdown rendered (read-only; your text is not changed)",
                                is_preview,
                                true,
                                &self.segments[1],
                            )),
                    ),
            )
            .child(div().flex_1().min_h(px(0.)).child(if is_preview {
                preview_frame.into_any_element()
            } else {
                self.area.clone().into_any_element()
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .mt(px(8.))
                    .text_size(px(12.))
                    .child(
                        div()
                            .flex_none()
                            .text_color(if long { palette.warning } else { palette.text_muted })
                            .child(a11y::text("hint", hint)),
                    )
                    .children(blocked.map(|reason| {
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .ml(px(12.))
                            .truncate()
                            .text_right()
                            .text_color(palette.text_muted)
                            .child(a11y::text("blocked", reason))
                    })),
            )
    }
}

// -------------------------------------------------------------------------------------------------------------------
// The preview's blocks (C#: `CommitEditorView.Render`)

fn render_block(block: &MarkdownBlock, palette: &Palette, window: &Window) -> AnyElement {
    let mut content = match block.kind {
        MarkdownBlockKind::Heading => {
            let size = match block.level {
                1 => 20.,
                2 => 17.,
                3 => 15.,
                _ => 13.5,
            };
            inline_text(&block.runs, size, true, palette, window).into_any_element()
        }
        MarkdownBlockKind::Paragraph => inline_text(&block.runs, 13., false, palette, window).into_any_element(),
        MarkdownBlockKind::ListItem => div()
            .flex()
            .flex_row()
            .ml(px(block.depth as f32 * 18.))
            .child(
                div()
                    .flex_none()
                    .min_w(px(18.))
                    .mr(px(4.))
                    .text_size(px(13.))
                    .text_color(palette.text_muted)
                    .child(SharedString::from(block.marker.clone().unwrap_or_else(|| "•".to_string()))),
            )
            .child(div().flex_1().min_w(px(0.)).child(inline_text(&block.runs, 13., false, palette, window)))
            .into_any_element(),
        MarkdownBlockKind::Code | MarkdownBlockKind::Raw => div()
            .rounded(px(4.))
            .bg(palette.panel_alt_bg)
            .px(px(10.))
            .py(px(6.))
            .font_family(MONO_FONT)
            .text_size(px(12.5))
            .child(SharedString::from(
                block.text.clone().unwrap_or_default().trim_end_matches(['\r', '\n']).to_string(),
            ))
            .into_any_element(),
        MarkdownBlockKind::Rule => div().my(px(4.)).h(px(1.)).w_full().bg(palette.line).into_any_element(),
        MarkdownBlockKind::Quote => div().into_any_element(),
    };
    if block.kind != MarkdownBlockKind::ListItem && block.depth > 0 {
        content = div().ml(px(block.depth as f32 * 18.)).child(content).into_any_element();
    }
    for _ in 0..block.quote_depth {
        content = div()
            .border_l(px(3.))
            .border_color(palette.line_strong)
            .pl(px(10.))
            .text_color(palette.text_muted)
            .child(content)
            .into_any_element();
    }
    content
}

fn inline_text(runs: &[MarkdownRun], size: f32, heading: bool, palette: &Palette, _window: &Window) -> gpui::Div {
    let base = gpui::font(UI_FONT);
    let mut text = String::new();
    let mut text_runs: Vec<TextRun> = Vec::new();
    for run in runs {
        if run.line_break {
            text.push('\n');
            text_runs.push(plain_run(1, &base, palette.text));
            continue;
        }
        if run.text.is_empty() {
            continue;
        }
        let mut font = base.clone();
        if heading || run.bold {
            font.weight = gpui::FontWeight::SEMIBOLD;
        }
        if run.italic {
            font.style = gpui::FontStyle::Italic;
        }
        if run.code {
            font.family = MONO_FONT.into();
        }
        let link = run.link.is_some();
        let color: Hsla = if link { palette.accent_text_link() } else { palette.text };
        text.push_str(&run.text);
        text_runs.push(TextRun {
            len: run.text.len(),
            font,
            color,
            background_color: run.code.then_some(palette.panel_alt_bg),
            underline: link.then(|| gpui::UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false }),
            strikethrough: run.strike.then(|| gpui::StrikethroughStyle { color: Some(color), thickness: px(1.) }),
        });
    }
    div().text_size(px(size)).child(StyledText::new(text).with_runs(text_runs))
}

fn plain_run(len: usize, font: &gpui::Font, color: Hsla) -> TextRun {
    TextRun { len, font: font.clone(), color, background_color: None, underline: None, strikethrough: None }
}

trait LinkColor {
    fn accent_text_link(&self) -> Hsla;
}

impl LinkColor for Palette {
    /// C#: links use `SgAccentText`; here the accent that reads on the dialog surface (`accent_text` is the
    /// on-accent colour, white).
    fn accent_text_link(&self) -> Hsla {
        self.accent
    }
}
