//! Line staging in the comparison's header and menu (new; the Changes comparison only). While lines of the file are
//! picked, the header shows "3 lines selected" with Stage (Unstage for a staged file) and Clear, before the toolbar;
//! the diff's context menu adds the line commands after Copy and Select all. The picking itself is in `view.rs`, the
//! picked lines in `sgd_workspace::workflow::LineStaging`.

use gpui::{AnyElement, App, Entity, IntoElement, ParentElement as _, Styled as _, div, prelude::*, px};
use sgd_workspace::commands::changes_commands;
use sgd_workspace::workflow::{LineAction, LineStaging};

use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::controls::menu::MenuChoice;
use crate::kit::ic;
use crate::palette::Palette;
use crate::views::command::{self, BindCommand as _};

/// Below this width the comparison's header shows the bar's short form and drops the folder and the counts.
const NARROW: f32 = 760.0;

/// Lines are picked and the comparison (as last drawn) is narrow.
pub(super) fn is_narrow(lines: Option<&Entity<LineStaging>>, diff: &Entity<super::view::DiffView>, cx: &App) -> bool {
    let picking = lines.is_some_and(|lines| {
        let staging = lines.read(cx);
        staging.count() > 0 && staging.enabled()
    });
    picking && diff.read(cx).probe().bounds.is_some_and(|bounds| f32::from(bounds.size.width) < NARROW)
}

/// The bar, or None while no line is picked. `narrow`: "4 lines" instead of "4 lines selected" (a screen reader still
/// hears the whole).
pub(super) fn bar(lines: &Entity<LineStaging>, narrow: bool, palette: &Palette, cx: &App) -> Option<AnyElement> {
    let staging = lines.read(cx);
    if staging.count() == 0 || !staging.enabled() {
        return None;
    }
    let unstaging = staging.side() == LineAction::Unstage;
    let (apply_id, verb, icon) = if unstaging {
        (changes_commands::UNSTAGE_LINES, "Unstage", ic::MINUS)
    } else {
        (changes_commands::STAGE_LINES, "Stage", ic::PLUS)
    };
    let registry = command::registry(cx)?;
    let registry = registry.read(cx);
    let apply_spec = A11y::command(registry.get(apply_id)?, None);
    let clear_spec = A11y::command(registry.get(changes_commands::CLEAR_LINES)?, None);
    let apply_enabled = registry.can_execute(apply_id, cx);
    let palette = *palette;
    Some(
        div()
            .id("line-bar")
            .a11y(A11y::group("Selected lines"))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.0))
            .pl(px(8.0))
            .child(
                div()
                    .id("lines-selected")
                    .a11y(A11y::text(staging.summary()))
                    .mr(px(4.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .child(if narrow {
                        staging.summary().trim_end_matches(" selected").to_string()
                    } else {
                        staging.summary()
                    }),
            )
            .child(
                div()
                    .id("lines-apply")
                    .a11y(apply_spec)
                    .relative()
                    .h(px(24.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .when(apply_enabled, |d| {
                        d.bg(palette.accent)
                            .text_color(palette.accent_text)
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.accent_hover))
                    })
                    .when(!apply_enabled, |d| d.text_color(palette.text_disabled))
                    .child(crate::kit::icon(
                        icon,
                        12.0,
                        if apply_enabled { palette.accent_text } else { palette.text_disabled },
                    ))
                    .child(verb)
                    .child(crate::kit::probe("lines:apply"))
                    .bind_command(apply_id, cx),
            )
            .child(
                div()
                    .id("lines-clear")
                    .a11y(clear_spec)
                    .relative()
                    .h(px(24.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .text_color(palette.text_muted)
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.row_hover))
                    .child("Clear")
                    .child(crate::kit::probe("lines:clear"))
                    .bind_command(changes_commands::CLEAR_LINES, cx),
            )
            .child(div().w(px(1.0)).h(px(16.0)).ml(px(6.0)).bg(palette.line))
            .into_any_element(),
    )
}

/// The context menu's line commands (after Copy and Select all), for the list the file is in.
pub(super) fn menu_entries(lines: Option<&Entity<LineStaging>>, cx: &App) -> Vec<MenuChoice> {
    let Some(staging) = lines.map(|lines| lines.read(cx)).filter(|staging| staging.shown().is_some()) else {
        return Vec::new();
    };
    let (single, apply, hunk) = if staging.side() == LineAction::Unstage {
        (changes_commands::UNSTAGE_LINE, changes_commands::UNSTAGE_LINES, changes_commands::UNSTAGE_HUNK)
    } else {
        (changes_commands::STAGE_LINE, changes_commands::STAGE_LINES, changes_commands::STAGE_HUNK)
    };
    let mut entries = vec![MenuChoice::Separator];
    if staging.target_line().is_some() {
        entries.push(MenuChoice::Command(single));
    }
    entries.extend([
        MenuChoice::Command(apply),
        MenuChoice::Command(hunk),
        MenuChoice::Command(changes_commands::CLEAR_LINES),
    ]);
    entries
}
