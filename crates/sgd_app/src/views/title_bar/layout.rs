//! The title row's widths: what C#'s `ShrinkPanel` and Avalonia's measure pass decide. The chips share what the sync
//! button, Settings and the window controls leave, and the longer name narrows first; GPUI's flex shrinks every item in
//! proportion to its size, so the view computes the widths itself from the text's measured width and gives each chip
//! its own.
//!
//! Port of `Controls/ShrinkPanel.cs` (`Distribute`) and the sizes `TitleBar.axaml` gives its parts.

use gpui::{FontWeight, Hsla, SharedString, TextRun, Window, font, px};

use crate::assets::{MONO_FONT, UI_FONT};

/// The width of `text` in the UI font at `size` px, as the window would draw it.
pub fn text_width(window: &Window, text: &str, size: f32, weight: FontWeight) -> f32 {
    family_width(window, UI_FONT, text, size, weight)
}

/// The width of `text` in the mono font at `size` px.
pub fn mono_width(window: &Window, text: &str, size: f32) -> f32 {
    family_width(window, MONO_FONT, text, size, FontWeight::NORMAL)
}

fn family_width(window: &Window, family: &'static str, text: &str, size: f32, weight: FontWeight) -> f32 {
    if text.is_empty() {
        return 0.;
    }
    let mut ui_font = font(family);
    ui_font.weight = weight;
    let text: SharedString = text.to_string().into();
    let run = TextRun {
        len: text.len(),
        font: ui_font,
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let width: f32 = window.text_system().shape_line(text, px(size), &[run], None).width.into();
    width
}

/// The widest a chip is before its name trims: the worktree chip's and the branch chip's `MaxWidth`.
pub const WORKTREE_CHIP_MAX: f32 = 240.;
pub const BRANCH_CHIP_MAX: f32 = 300.;
/// `ShrinkPanel.MinItemWidth`'s default: the narrowest a chip becomes before the row overflows.
pub const MIN_CHIP_WIDTH: f32 = 72.;
/// The space between the chips.
pub const CHIP_SPACING: f32 = 8.;

/// A chip's width for a name `text_px` wide: padding 9 + 7, border 2, icon 16 and its margin 8, chevron 14 and its
/// margin 6. Whole pixels, rounded up (the layout rounds sizes to pixels, and a name even a fraction wider than the
/// room it gets is trimmed).
pub fn chip_natural_width(text_px: f32) -> f32 {
    (text_px + 9. + 7. + 2. + 16. + 8. + 14. + 6.).ceil() + 1.
}

/// `ShrinkPanel.Distribute`: children at their natural widths; when the row does not fit in `available` (the gaps
/// included), the widest narrow first, down to a common cap, and none below `min_item` (or its share, if smaller).
/// Widths are whole pixels, as the C# panel floors them.
pub fn distribute(natural: &[f32], spacing: f32, available: f32, min_item: f32) -> Vec<f32> {
    let count = natural.len();
    let gaps = count.saturating_sub(1) as f32 * spacing;
    let room = available - gaps;
    let mut widths = natural.to_vec();
    if count == 0 || natural.iter().sum::<f32>() <= room {
        return widths;
    }
    let mut left = room.max(0.);
    let mut remaining = count;
    let floor = min_item.min(left / remaining as f32);
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by(|a, b| natural[*a].total_cmp(&natural[*b]));
    for index in order {
        let share = floor.max(left / remaining as f32);
        let width = natural[index].min(share);
        widths[index] = width.floor();
        left = (left - width).max(0.);
        remaining -= 1;
    }
    widths
}

/// The sync group's width: the primary segment (10 px padding, the 15 px icon, 6 px gaps, the verb and the counts), a
/// 1 px seam and the 26 px chevron segment.
pub fn sync_group_width(label_px: f32, counts_px: f32) -> f32 {
    let counts = if counts_px > 0. { 6. + counts_px } else { 0. };
    (10. + 15. + 6. + label_px + counts + 10.).ceil() + 1. + 26.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_fit_keep_their_natural_widths() {
        assert_eq!(distribute(&[120., 90.], 8., 400., 72.), [120., 90.]);
    }

    #[test]
    fn a_chip_widens_when_its_name_gets_longer_and_returns_to_its_short_width() {
        // C#: `ChipPanelFollowsNames`: "main" then "feature/redirect-cleanup", in a 400 px row.
        let short = distribute(&[70., 60.], 8., 400., 72.);
        let long = distribute(&[210., 120.], 8., 400., 72.);
        assert_eq!(short, [70., 60.]);
        assert!(long[0] > short[0] * 2. && long == [210., 120.]);
        assert_eq!(distribute(&[70., 60.], 8., 400., 72.), short);
    }

    #[test]
    fn the_longer_name_narrows_first() {
        // 600 px of names in a 400 px row: the short one stays whole.
        let widths = distribute(&[500., 100.], 8., 400., 72.);
        assert_eq!(widths[1], 100.);
        assert!(widths[0] < 500. && widths[0] + widths[1] + 8. <= 400.);
        assert_eq!(widths, [292., 100.]);
    }

    #[test]
    fn two_long_names_share_the_row_equally() {
        let widths = distribute(&[400., 400.], 8., 300., 72.);
        assert_eq!(widths, [146., 146.]);
    }

    #[test]
    fn no_chip_gets_less_than_its_floor_while_there_is_room_for_it() {
        let widths = distribute(&[300., 300.], 8., 200., 72.);
        assert!(widths.iter().all(|width| *width >= 72.), "{widths:?}");
        // Less room than two floors: each gets its share.
        let tight = distribute(&[300., 300.], 8., 100., 72.);
        assert_eq!(tight, [46., 46.]);
    }

    #[test]
    fn nothing_is_left_of_nothing() {
        assert!(distribute(&[], 8., 100., 72.).is_empty());
        assert_eq!(distribute(&[100.], 8., 0., 72.), [0.]);
    }

    #[test]
    fn a_chip_is_whole_pixels_with_room_to_spare_for_the_rounding() {
        assert_eq!(chip_natural_width(48.7), 49. + 62. + 1.);
    }

    #[test]
    fn the_sync_group_counts_the_verb_and_the_counts() {
        assert_eq!(sync_group_width(30., 0.), 10. + 15. + 6. + 30. + 10. + 1. + 26.);
        assert_eq!(sync_group_width(30., 20.), 10. + 15. + 6. + 30. + 6. + 20. + 10. + 1. + 26.);
        // A fraction of a pixel more text is a pixel more room.
        assert_eq!(sync_group_width(30.2, 0.), 10. + 15. + 6. + 31. + 10. + 1. + 26.);
    }
}
