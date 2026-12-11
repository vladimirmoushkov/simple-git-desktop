//! History's search box: commit ID or words from the message; Enter searches, Esc clears.
//!
//! TODO(port): `Views/HistoryView.axaml` (`SearchBox`): its tooltip ("Commit ID or words from the message. Enter
//! searches, Esc clears."), the Clear search button inside the box (`history.clearSearch`), and the legend while
//! another branch is shown (`MarksLegend`: "● marks commits that feature/x does not have"). The text box and its
//! events are `HistoryTab`'s (`search`).

use gpui::{App, Entity, IntoElement, ParentElement, Styled, Window, div, px};

use crate::kit::ic;
use crate::text_input::{TextInput, field_frame};

/// The search box over the commit list.
pub(super) fn search_box(input: &Entity<TextInput>, window: &Window, cx: &App) -> impl IntoElement + use<> {
    div().flex_none().mx(px(8.)).mt(px(8.)).mb(px(6.)).child(field_frame(input, Some(ic::SEARCH), window, cx))
}
