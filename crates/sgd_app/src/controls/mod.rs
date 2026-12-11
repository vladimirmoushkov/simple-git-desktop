//! Shared controls of the dialogs: the buttons, check box, drop-down, multi-line text area and the small pieces
//! around fields (label, hint, frame). They draw what the C# app's control themes draw
//! (`Theme/Controls.axaml`: `Button`, `.primary`, `.danger`, `TextBox`, `ComboBox`, `CheckBox`, `Label.field`,
//! `TextBlock.hint`) from the generated `Palette`.

pub mod button;
pub mod check_box;
pub mod dropdown;
pub mod field;
pub mod text_area;

pub use button::{Button, ButtonKind, icon_button};
pub use check_box::CheckBox;
pub use dropdown::{DropItem, Dropdown, DropdownEvent};
pub use field::{field_label, hint_line, scroll_thumb, text_field};
pub use text_area::{TextArea, TextAreaEvent};

/// Registers the key bindings of every control here (call once at start, with the other `bind_keys`).
pub fn bind_keys(cx: &mut gpui::App) {
    button::bind_keys(cx);
    check_box::bind_keys(cx);
    dropdown::bind_keys(cx);
    text_area::bind_keys(cx);
}
