//! The seam between the sidebar and the comparison: a 1 px line in the palette's `line`.
//!
//! TODO(port): `MainWindow.axaml`'s `SidebarSplitter` (a `GridSplitter` 3 px either side of the seam, "Resize the
//! sidebar"): dragging resizes the sidebar between 258 and 540 px (382 by default), the width is kept in the
//! settings like C#'s, and the title's repository chip and the status row's left part follow the sidebar's width
//! (they are 383 px wide today). Owner: agent E.

use gpui::{IntoElement, Styled, div, px};

use crate::palette::Palette;

pub fn seam(palette: &Palette) -> impl IntoElement + use<> {
    div().w(px(1.)).flex_none().h_full().bg(palette.line)
}
