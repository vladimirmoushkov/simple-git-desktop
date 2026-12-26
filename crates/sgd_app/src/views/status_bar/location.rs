//! The status row's left part, over the sidebar (C#: `StatusBar.axaml`'s `Location` dock panel): the checkout's path
//! (or a notice; C#: `IdleText`) with the notice's buttons or the way back to the superproject right after it, and the
//! open-folder and open-terminal buttons at the sidebar's edge.
//!
//! The text is cut in the middle (a path keeps its last folder) when it is longer than the room; the buttons after it stay whole (C#: the `Idle`
//! grid is left-aligned, its text column shrinks, the button columns are `Auto`).

use gpui::{AnyElement, IntoElement, ParentElement, Pixels, SharedString, Styled, div, prelude::*, px};

use super::ChromeButton;
use crate::controls::a11y::{A11y, AccessibleExt as _};
use crate::kit::{MiddleText, middle_text, probe, tip};
use crate::palette::Palette;

/// A path keeps its last folder when the room runs short; a notice keeps both of its ends.
fn idle_text(text: SharedString, short: Option<SharedString>, palette: &Palette) -> MiddleText {
    let is_path = std::path::Path::new(text.as_ref()).is_absolute();
    let line = middle_text(text, palette.chrome_muted).size(12.);
    let line = match short {
        Some(short) => line.instead(short).probe_instead("status:short"),
        None => line,
    };
    if is_path { line.path() } else { line }
}

/// What the left part shows. `width` is the sidebar's width: the column follows it.
pub(super) struct Left {
    pub width: Pixels,
    pub path: SharedString,
    /// Said in place of a notice that does not fit.
    pub short: Option<SharedString>,
    /// A notice's buttons, after the text (when the idle text is that notice).
    pub notice: Option<AnyElement>,
    /// Back to the superproject, after the text.
    pub back: Option<AnyElement>,
    pub folder: ChromeButton,
    pub terminal: ChromeButton,
}

impl Left {
    pub(super) fn render(self, palette: &Palette) -> impl IntoElement + use<> {
        div()
            .w(self.width)
            .flex_none()
            .pl(px(76.))
            .pr(px(7.))
            .pb(px(4.))
            .flex()
            .flex_row()
            .items_center()
            // The path or the notice, left-aligned; its text shrinks, the buttons after it do not.
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .id("idle-text")
                            .a11y(A11y::text(self.path.clone()))
                            .min_w(px(0.))
                            .flex()
                            .relative()
                            .tooltip(tip(self.path.clone()))
                            .child(probe("status:path"))
                            .child(idle_text(self.path, self.short, palette)),
                    )
                    .children(self.notice.map(|notice| div().flex_none().ml(px(6.)).child(notice)))
                    .children(self.back.map(|back| div().flex_none().ml(px(6.)).child(back))),
            )
            .child(div().flex().flex_row().flex_none().gap(px(2.)).ml(px(8.)).child(self.folder).child(self.terminal))
    }
}
