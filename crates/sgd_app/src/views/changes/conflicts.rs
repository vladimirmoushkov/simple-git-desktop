//! Conflicts in the Changes tab: the tools under the lists while the selected file has a conflict, and the note that
//! says what Continue commits during a cherry-pick. Port of `Sidebar.axaml`'s `ConflictTools` and `CherryPickNote`.
//! The conflict rows themselves (the Conflict tag, the status letter) are in `lists.rs`.
//!
//! The tools are full-width 28 px buttons: "Use feature/x's version", "Use 7f3a9b21's version" (outside a cherry-pick:
//! "Use this checkout's version" and "Use the other side's version", from `CherryPickBanner`), "Open in editor" and
//! "Mark resolved and stage" (primary), bound to their commands. Accessibility: each button is named by its text, with
//! the command's description as help text.

use gpui::{AnyElement, App, Entity, FocusHandle, IntoElement, ParentElement as _, Styled as _, div, prelude::*, px};
use sgd_workspace::commands::{cherry_pick_commands, history_commands};
use sgd_workspace::workflow::{ChangesWorkflow, CherryPickBanner};

use crate::controls::a11y;
use crate::controls::button::ButtonKind;
use crate::dialogs::command_button;
use crate::palette::Palette;

fn tool(
    id: &'static str,
    command_id: &'static str,
    text: String,
    kind: ButtonKind,
    focus: &FocusHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .relative()
        .w_full()
        .child(
            command_button(id, command_id, &text, cx)
                .kind(kind)
                .focus(focus)
                .accessible_name(text.clone())
                .content(div().w_full().min_w(px(0.)).truncate().child(text)),
        )
        .child(super::corner_probe(format!("conflict:{id}")))
}

/// The conflict tools, under the lists (C#: the `ChangesPane` grid's row 1), while the selected file has a conflict.
pub(super) fn conflict_tools(
    changes: &Entity<ChangesWorkflow>,
    cherry_pick: &Entity<CherryPickBanner>,
    stops: &[FocusHandle; 4],
    palette: &Palette,
    cx: &App,
) -> Option<AnyElement> {
    if !changes.read(cx).selected_is_conflict() {
        return None;
    }
    let banner = cherry_pick.read(cx);
    let (ours, theirs) = (banner.use_ours_text(), banner.use_theirs_text());
    Some(
        div()
            .id("conflict-tools")
            .flex_none()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(palette.line)
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(tool("use-ours", cherry_pick_commands::USE_OURS, ours, ButtonKind::Secondary, &stops[0], cx))
            .child(tool("use-theirs", cherry_pick_commands::USE_THEIRS, theirs, ButtonKind::Secondary, &stops[1], cx))
            .child(tool(
                "open-in-editor",
                history_commands::OPEN_IN_EDITOR,
                "Open in editor".into(),
                ButtonKind::Secondary,
                &stops[2],
                cx,
            ))
            .child(tool(
                "mark-resolved",
                cherry_pick_commands::MARK_RESOLVED,
                "Mark resolved and stage".into(),
                ButtonKind::Primary,
                &stops[3],
                cx,
            ))
            .into_any_element(),
    )
}

/// During a cherry-pick: what Continue commits (row 2).
pub(super) fn cherry_pick_note(
    cherry_pick: &Entity<CherryPickBanner>,
    palette: &Palette,
    cx: &App,
) -> Option<AnyElement> {
    let banner = cherry_pick.read(cx);
    if !banner.has_message_note() {
        return None;
    }
    let note = banner.message_note()?;
    Some(
        div()
            .id("cherry-pick-note")
            .flex_none()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(palette.line)
            .text_size(px(12.))
            .text_color(palette.text_muted)
            .child(a11y::text("cherry-pick-note-text", note))
            .into_any_element(),
    )
}
