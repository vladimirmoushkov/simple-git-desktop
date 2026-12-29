//! Shared controls of the dialogs: the buttons, check box, drop-down, multi-line text area and the small pieces
//! around fields (label, hint, frame). They draw what the C# app's control themes draw
//! (`Theme/Controls.axaml`: `Button`, `.primary`, `.danger`, `TextBox`, `ComboBox`, `CheckBox`, `Label.field`,
//! `TextBlock.hint`) from the generated `Palette`.

pub mod a11y;
pub mod access_keys;
pub mod button;
pub mod check_box;
pub mod combo_text;
pub mod dropdown;
pub mod editing;
pub mod field;
pub mod list_box;
pub mod menu;
pub mod text_area;
pub mod widgets;

pub use a11y::{A11y, AccessibleExt, LiveSetting};
pub use button::{Button, ButtonKind, focus_stop, focus_stop_inside, icon_button};
pub use check_box::CheckBox;
pub use combo_text::{ComboText, ComboTextEvent};
pub use dropdown::{DropItem, Dropdown, DropdownEvent};
pub use field::{field_label, hint_line, live_hint_line, scroll_thumb, target_label, text_field};
pub use list_box::ListBox;
pub use menu::{CommandMenu, MenuEntry, MenuEvent};
pub use text_area::{TextArea, TextAreaEvent};
pub use widgets::{Segment, detection_panel, group_heading, segments, spinner, status_strip};

/// Registers the key bindings of every control here (call once at start, with the other `bind_keys`).
pub fn bind_keys(cx: &mut gpui::App) {
    button::bind_keys(cx);
    check_box::bind_keys(cx);
    combo_text::bind_keys(cx);
    dropdown::bind_keys(cx);
    list_box::bind_keys(cx);
    menu::bind_keys(cx);
    text_area::bind_keys(cx);
}
