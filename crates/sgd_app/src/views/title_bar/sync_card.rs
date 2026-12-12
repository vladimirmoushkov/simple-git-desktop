//! The sync card: the commits to push and to pull, shown while the pointer rests on the sync button's primary segment
//! (also while the button is disabled) or keyboard focus is on it, and the summary screen readers get as the button's
//! help text. Port of `Views/SyncCard.axaml(.cs)` and of the card handling of `Views/TitleBar.axaml.cs` over
//! `SyncCardViewModel` (which decides when it opens and closes; the view forwards the pointer, focus and what dismisses
//! it).
//!
//! - One line (and the last fetch under it when up to date), or sections: a 28 px header (icon, "2 commits to push
//!   to", the upstream trimmed in the middle), 28 px commit rows with the captions in columns (author, ID, age; the
//!   widths are shared by the rows of a section), "and N more" in 24 px, and for a diverged branch a muted footer.
//! - It sits under the sync group, right edges aligned, 440 px wide (narrower only where the window has less room), on
//!   the selector flyouts' surface. It never takes focus and has no interactive rows. The whole card holds the pointer,
//!   not only its text.
//! - While it is open the window's clicks are watched: a click anywhere outside it dismisses it (the click still lands:
//!   the listener only watches), and so does Escape (`TitleBar::dismiss_card`).

use gpui::{
    AnyElement, App, DispatchPhase, Entity, FontWeight, InteractiveElement as _, IntoElement, MouseDownEvent,
    ParentElement, StatefulInteractiveElement as _, Styled, Window, canvas, div, prelude::*, px,
};
use sgd_workspace::header::{SyncCardContent, SyncCardRow, SyncCardRowKind, SyncCardSection};
use sgd_workspace::shell::SyncCardViewModel;

use super::icons::icon_path;
use super::layout::{mono_width, text_width};
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::kit::{self, icon, middle_text, probe};
use crate::palette::Palette;

/// The card's widest width (C#: `TitleBar.CardWidth`).
pub const CARD_WIDTH: f32 = 440.;
/// The narrowest it gets where the window has little room.
const MIN_WIDTH: f32 = 200.;
/// The room kept between the card and the window's edge.
const MARGIN: f32 = 8.;

/// The card's width given the x of the sync group's right edge: 440 px, or what the window leaves left of it.
pub fn card_width(group_right: f32) -> f32 {
    (group_right - MARGIN).clamp(MIN_WIDTH, CARD_WIDTH)
}

/// The caption column widths of one section: shared by its rows so the captions line up (C#: `SharedSizeGroup`).
struct Columns {
    author: f32,
    id: f32,
    age: f32,
}

fn columns(window: &Window, section: &SyncCardSection) -> Columns {
    let mut columns = Columns { author: 0., id: 0., age: 0. };
    for row in section.rows.iter().filter(|row| row.is_commit()) {
        if row.has_author() {
            columns.author =
                columns.author.max(text_width(window, &row.author_part(), 11., FontWeight::NORMAL).min(120.));
        }
        columns.id = columns.id.max(mono_width(window, row.short_id.as_deref().unwrap_or(""), 11.));
        columns.age = columns.age.max(text_width(window, &row.age_part(), 11., FontWeight::NORMAL));
    }
    // Whole pixels with one to spare: the layout rounds, and a caption a fraction too wide for its column wraps.
    let whole = |width: f32| if width > 0. { width.ceil() + 1. } else { 0. };
    Columns { author: whole(columns.author), id: whole(columns.id), age: whole(columns.age) }
}

fn row(row: &SyncCardRow, index: usize, columns: &Columns, palette: &Palette) -> AnyElement {
    let base = div().id(("sync-card-row", index)).flex().flex_row().items_center().mx(px(0.)).ml(px(36.)).mr(px(12.));
    match row.kind {
        SyncCardRowKind::Commit => base
            .a11y(A11y::text(row.to_string()))
            .h(px(28.))
            .child(div().flex_1().min_w(px(0.)).mr(px(12.)).truncate().child(row.text.clone()))
            .child(
                div()
                    .w(px(columns.author))
                    .flex_none()
                    .whitespace_nowrap()
                    .truncate()
                    .flex()
                    .justify_end()
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .child(row.author_part()),
            )
            .child(
                div()
                    .w(px(columns.id))
                    .flex_none()
                    .whitespace_nowrap()
                    .font_family(crate::assets::MONO_FONT)
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .relative()
                    .child(probe(format!("sync:card:id:{index}")))
                    .child(row.short_id.clone().unwrap_or_default()),
            )
            .child(
                div()
                    .w(px(columns.age))
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .child(row.age_part()),
            )
            .into_any_element(),
        SyncCardRowKind::More => base
            .a11y(A11y::text(row.text.clone()))
            .h(px(24.))
            .text_size(px(11.))
            .text_color(palette.text_muted)
            .child(row.text.clone())
            .into_any_element(),
        SyncCardRowKind::Note => base
            .a11y(A11y::text(row.text.clone()))
            .h(px(28.))
            .text_size(px(12.))
            .text_color(palette.text_muted)
            .child(div().min_w(px(0.)).truncate().child(row.text.clone()))
            .into_any_element(),
        // Space kept for a commit still being read: the card does not change height when it arrives.
        SyncCardRowKind::Blank => base.h(px(28.)).into_any_element(),
    }
}

fn section(window: &Window, section: &SyncCardSection, index: usize, palette: &Palette) -> AnyElement {
    let columns = columns(window, section);
    let path = icon_path(section.icon).unwrap_or("icons/arrow-up.svg");
    div()
        .flex()
        .flex_col()
        .when(section.has_separator(), |d| d.child(kit::hline(palette.line).my(px(4.))))
        .child(
            div()
                .id(("sync-card-header", index))
                .a11y(A11y::text(section.header.clone()))
                .flex()
                .flex_row()
                .items_center()
                .h(px(28.))
                .mx(px(12.))
                .child(icon(path, 16., palette.text_muted).mr(px(8.)))
                .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(section.lead().to_string()))
                .children(section.name.clone().filter(|_| section.has_name()).map(|name| {
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .ml(px(4.))
                        .child(middle_text(name, palette.text).weight(FontWeight::SEMIBOLD))
                })),
        )
        .children(section.rows.iter().enumerate().map(|(n, r)| row(r, index * 100 + n, &columns, palette)))
        .into_any_element()
}

/// The card, with its width; `None` while it is closed.
pub(super) fn sync_card(
    card: &Entity<SyncCardViewModel>,
    group_right: f32,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    let model = card.read(cx);
    if !model.is_open() {
        return None;
    }
    let palette = *Palette::get(cx);
    let content: &SyncCardContent = model.content();
    let width = card_width(group_right);
    let hover = card.clone();
    let watch = card.clone();
    Some(
        div()
            .id("sync-card")
            .occlude()
            .on_hover(move |hovered, _, cx| {
                hover.update(cx, |card, cx| {
                    if *hovered {
                        card.pointer_entered_card();
                    } else {
                        card.pointer_exited_card(cx);
                    }
                })
            })
            .relative()
            .w(px(width))
            .py(px(4.))
            .rounded(px(8.))
            .bg(palette.raised_bg)
            .border_1()
            .border_color(palette.popup_line)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(palette.text)
            .child(probe("sync:card"))
            .child(watch_window(watch))
            .children(content.line.clone().map(|line| {
                div()
                    .id("sync-card-line")
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .mx(px(12.))
                    .my(px(6.))
                    .child(div().id("sync-card-line-text").a11y(A11y::text(line.clone())).child(line))
                    .children(content.detail.clone().map(|detail| {
                        div()
                            .id("sync-card-detail")
                            .a11y(A11y::text(detail.clone()))
                            .min_h(px(16.))
                            .text_size(px(12.))
                            .text_color(palette.text_muted)
                            .child(detail)
                    }))
            }))
            .children(content.sections.iter().enumerate().map(|(index, s)| section(window, s, index, &palette)))
            .children(content.footer.clone().map(|footer| {
                div().child(kit::hline(palette.line).my(px(4.))).child(
                    div()
                        .id("sync-card-footer")
                        .a11y(A11y::text(footer.clone()))
                        .mx(px(12.))
                        .my(px(6.))
                        .text_size(px(12.))
                        .text_color(palette.text_muted)
                        .child(footer),
                )
            }))
            .into_any_element(),
    )
}

/// While the card is drawn, a press anywhere outside it dismisses it. The press still lands (this only watches); the
/// primary segment's own click dismisses it too and still runs its verb. Escape is `TitleBar::dismiss_card`, called by
/// the window's key handler (the card is not on the focus path, so it gets no key events of its own).
fn watch_window(card: Entity<SyncCardViewModel>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.on_mouse_event({
                let card = card.clone();
                move |event: &MouseDownEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && !bounds.contains(&event.position) {
                        card.update(cx, |card, cx| card.dismiss(cx));
                    }
                }
            });
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_is_440_px_wide_unless_the_window_leaves_less_room() {
        assert_eq!(card_width(862.), 440.);
        assert_eq!(card_width(300.), 292.);
        assert_eq!(card_width(100.), 200.);
    }
}
