//! Conflicts in the Changes tab: the tools under the lists while the selected file has a conflict, and the note that
//! says what Continue commits during a cherry-pick. Port of `Sidebar.axaml`'s `ConflictTools` and `CherryPickNote`.
//! The conflict rows themselves (the Conflict tag, the status letter) are in `lists.rs`.
//!
//! The tools are 28 px buttons, full width (two to a row in a short pane where their texts fit): "Use feature/x's version", "Use 7f3a9b21's version" (outside a cherry-pick:
//! "Use this checkout's version" and "Use the other side's version", from `CherryPickBanner`), "Open in editor" and
//! "Mark resolved and stage" (primary), bound to their commands. Accessibility: each button is named by its text, with
//! the command's description as help text.

use gpui::{
    AnyElement, App, Entity, FocusHandle, FontWeight, IntoElement, ParentElement as _, Styled as _, Window, div,
    prelude::*, px,
};
use sgd_workspace::commands::{cherry_pick_commands, history_commands};
use sgd_workspace::workflow::{ChangesWorkflow, CherryPickBanner};

use crate::controls::a11y;
use crate::controls::button::ButtonKind;
use crate::dialogs::command_button;
use crate::kit::middle_text;
use crate::palette::Palette;
use crate::views::title_bar::layout::text_width;

fn tool(
    id: &'static str,
    command_id: &'static str,
    text: String,
    // The part of `text` that can be long: it is cut in the middle, so that the words around it stay.
    name: Option<String>,
    kind: ButtonKind,
    focus: &FocusHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let mut button = command_button(id, command_id, &text, cx).kind(kind).focus(focus).accessible_name(text.clone());
    let ends =
        name.and_then(|name| text.split_once(&name).map(|(head, tail)| (head.chars().count(), tail.chars().count())));
    let content = match ends {
        None => div().w_full().min_w(px(0.)).truncate().child(text),
        Some((head, tail)) => {
            let enabled = crate::views::command::command(command_id, cx).enabled;
            if enabled {
                button = button.tooltip(text.clone());
            }
            let palette = Palette::get(cx);
            let color = if enabled { palette.text } else { palette.text_disabled };
            // (the line height of `middle_text` for this size)
            div()
                .w_full()
                .min_w(px(0.))
                .line_height(px(17.))
                .flex()
                .child(div().min_w(px(0.)).flex().child(middle_text(text, color).keep_around(head, tail)))
        }
    };
    div().relative().w_full().child(button.content(content)).child(super::corner_probe(format!("conflict:{id}")))
}

/// The conflict tools, under the lists (C#: the `ChangesPane` grid's row 1), while the selected file has a conflict.
pub(super) fn conflict_tools(
    changes: &Entity<ChangesWorkflow>,
    cherry_pick: &Entity<CherryPickBanner>,
    stops: &[FocusHandle; 4],
    // Two buttons to a row where the sidebar is wide enough for two.
    short: bool,
    window: &Window,
    palette: &Palette,
    cx: &App,
) -> Option<AnyElement> {
    if !changes.read(cx).selected_is_conflict() {
        return None;
    }
    let banner = cherry_pick.read(cx);
    let (ours, theirs) = (banner.use_ours_text(), banner.use_theirs_text());
    // Outside a cherry-pick the text names no branch.
    let target = banner.is_visible().then(|| banner.target());
    let texts = [ours.clone(), theirs.clone(), "Open in editor".to_string(), "Mark resolved and stage".to_string()];
    // In a short pane two buttons share a row where both their texts fit whole: each asks for its text's width, with the
    // button's padding and border (the primary button's text is semibold).
    let widths = texts.iter().enumerate().map(|(index, text)| {
        let weight = if index == 3 { FontWeight::SEMIBOLD } else { FontWeight::NORMAL };
        text_width(window, text, 13., weight) + 28.
    });
    let widths: Vec<f32> = widths.collect();
    let [ours_text, theirs_text, open_text, resolve_text] = texts;
    let buttons = [
        tool("use-ours", cherry_pick_commands::USE_OURS, ours_text, target, ButtonKind::Secondary, &stops[0], cx)
            .into_any_element(),
        tool("use-theirs", cherry_pick_commands::USE_THEIRS, theirs_text, None, ButtonKind::Secondary, &stops[1], cx)
            .into_any_element(),
        tool("open-in-editor", history_commands::OPEN_IN_EDITOR, open_text, None, ButtonKind::Secondary, &stops[2], cx)
            .into_any_element(),
        tool(
            "mark-resolved",
            cherry_pick_commands::MARK_RESOLVED,
            resolve_text,
            None,
            ButtonKind::Primary,
            &stops[3],
            cx,
        )
        .into_any_element(),
    ];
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
            .flex_row()
            .flex_wrap()
            .gap(px(4.))
            .children(buttons.into_iter().zip(widths).map(|(button, width)| {
                let mut cell = div().flex().flex_col().min_w(px(0.)).child(button);
                if short {
                    cell = cell.flex_grow(1.);
                    cell.style().flex_basis = Some(px(width).into());
                } else {
                    cell = cell.w_full();
                }
                cell
            }))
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
