//! Accessibility: what screen readers (Narrator and NVDA, VoiceOver, Orca) get from an element. Port of the C# app's
//! `AutomationProperties` (`Name`, `HelpText`, `LiveSetting`, `AcceleratorKey`) and of the accessibility half of
//! `Input/CommandBinder.cs`.
//!
//! GPUI builds an AccessKit tree from every element that has **both** an id (`.id(...)`) and a role, and only while
//! assistive technology is connected (on Windows: when a UI Automation client first asks the window). Views describe
//! an element with one [`A11y`] value and apply it with [`AccessibleExt::a11y`]:
//!
//! ```ignore
//! div().id("fetch").a11y(A11y::button("Fetch").help("Download new commits").disabled(!enabled))
//! ```
//!
//! `A11y`'s constructors take the role and the name together, so neither can be forgotten. The mapping from C#:
//!
//! | C# (Avalonia) | `A11y` | GPUI / AccessKit | Windows UIA |
//! | --- | --- | --- | --- |
//! | `AutomationProperties.Name` | the constructor's name | `aria_label` | `Name` |
//! | `AutomationProperties.HelpText` | `.help(...)` | `aria_description` | `FullDescription` |
//! | `AutomationProperties.AcceleratorKey` | `.shortcut(...)` | `aria_keyshortcuts` | `AcceleratorKey` (not mapped at our pin) |
//! | `AutomationProperties.LiveSetting` | `.live(Live::Polite)` | `Node::set_live` | `LiveSetting` + `LiveRegionChanged` |
//! | `IsEnabled="False"` | `.disabled(true)` | `Node::set_disabled` | `IsEnabled` |
//! | `CheckBox.IsChecked` | `A11y::check_box(name, checked)` | `aria_toggled` | `TogglePattern` |
//! | `ListBoxItem.IsSelected` | `A11y::option(name, index, count, selected)` | `aria_selected`, position, size | `SelectionItemPattern`, `PositionInSet` |
//! | `ComboBox.IsDropDownOpen` | `.expanded(open)` | `aria_expanded` | `ExpandCollapsePattern` |
//! | a `TextBlock` (exposed by default) | `A11y::text(...)` or [`text`] | `Role::Label` with a value | `Text` control |
//! | the dialog surface | `A11y::dialog(title).modal()` | `Role::Dialog`, `Node::set_modal` | `IsDialog`, `WindowPattern.IsModal` |
//!
//! Text of a `Role::Label` node is its *value* (AccessKit takes a label's name from its value on every platform);
//! a live region announces that text when it appears or changes (Windows and Linux read the name, macOS the value,
//! which for a label are the same).

use gpui::accesskit::{self, Live};
use gpui::{ElementId, Role, SharedString, StatefulInteractiveElement, Toggled};
use sgd_workspace::commands::AppCommand;

/// How a live region speaks (C#: `AutomationProperties.LiveSetting`).
pub use gpui::accesskit::Live as LiveSetting;

/// Everything a screen reader gets from one element. Build it with a constructor (role and name), add states, and
/// apply it with [`AccessibleExt::a11y`].
#[derive(Clone, Debug, PartialEq)]
pub struct A11y {
    role: Role,
    name: SharedString,
    help: Option<SharedString>,
    shortcut: Option<SharedString>,
    value: Option<SharedString>,
    placeholder: Option<SharedString>,
    selected: Option<bool>,
    toggled: Option<Toggled>,
    expanded: Option<bool>,
    /// Zero-based position and the size of the set (AccessKit's convention; the platforms add one).
    position: Option<(usize, usize)>,
    level: Option<usize>,
    flags: Flags,
}

/// The node properties GPUI's element API does not set; written through `a11y_synthetic_children`, which hands out the
/// element's own node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Flags {
    live: Option<Live>,
    disabled: bool,
    modal: bool,
    read_only: bool,
    required: bool,
    busy: bool,
}

impl Flags {
    fn any(&self) -> bool {
        *self != Flags::default()
    }

    fn write(&self, node: &mut accesskit::Node) {
        if let Some(live) = self.live {
            node.set_live(live);
        }
        if self.disabled {
            node.set_disabled();
        }
        if self.modal {
            node.set_modal();
        }
        if self.read_only {
            node.set_read_only();
        }
        if self.required {
            node.set_required();
        }
        if self.busy {
            node.set_busy();
        }
    }
}

impl A11y {
    /// Any role with its name. Prefer the named constructors below.
    pub fn new(role: Role, name: impl Into<SharedString>) -> Self {
        Self {
            role,
            name: name.into(),
            help: None,
            shortcut: None,
            value: None,
            placeholder: None,
            selected: None,
            toggled: None,
            expanded: None,
            position: None,
            level: None,
            flags: Flags::default(),
        }
    }

    /// A push button. An icon button's name is its tooltip text (C#: `ToolTip.Tip` and `AutomationProperties.Name`
    /// are the same string).
    pub fn button(name: impl Into<SharedString>) -> Self {
        Self::new(Role::Button, name)
    }

    /// A button bound to a command (C#: `CommandBinder`): the command's label as the name, its description as the help
    /// text, its gesture as the shortcut, disabled while it cannot run. `name` replaces the label when the control
    /// says more ("Fetch origin"); pass `None` to keep it.
    pub fn command(command: &AppCommand, name: Option<SharedString>) -> Self {
        let mut spec =
            Self::button(name.unwrap_or_else(|| command.label().clone())).help(command.description().clone());
        if let Some(gesture) = command.gesture_text() {
            spec = spec.shortcut(gesture.clone());
        }
        spec.disabled(!command.is_enabled())
    }

    /// A two-state check box.
    pub fn check_box(name: impl Into<SharedString>, checked: bool) -> Self {
        Self::new(Role::CheckBox, name).toggled(checked)
    }

    /// One choice of a group where one is chosen (the theme segments).
    pub fn radio(name: impl Into<SharedString>, chosen: bool) -> Self {
        Self::new(Role::RadioButton, name).toggled(chosen)
    }

    /// A single-line text field; `value` is its text.
    pub fn text_input(name: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self::new(Role::TextInput, name).value(value)
    }

    /// A multi-line text field; `value` is its text.
    pub fn text_area(name: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self::new(Role::MultilineTextInput, name).value(value)
    }

    /// A drop-down list; `value` is the chosen item's text.
    pub fn combo_box(name: impl Into<SharedString>, value: impl Into<SharedString>, open: bool) -> Self {
        Self::new(Role::ComboBox, name).value(value).expanded(open)
    }

    /// A list of choices (the frame around the rows).
    pub fn list(name: impl Into<SharedString>, count: usize) -> Self {
        let mut spec = Self::new(Role::ListBox, name);
        spec.position = Some((0, count));
        spec
    }

    /// One row of a list: its zero-based index, the number of rows (also those not drawn) and whether it is selected.
    pub fn option(name: impl Into<SharedString>, index: usize, count: usize, selected: bool) -> Self {
        Self::new(Role::ListBoxOption, name).position(index, count).selected(selected)
    }

    /// Text that is read as it stands (C#: a `TextBlock`): the dialog's message, a field's label or hint.
    pub fn text(text: impl Into<SharedString>) -> Self {
        Self::new(Role::Label, SharedString::default()).value(text)
    }

    /// Text that is announced when it appears or changes (C#: a `TextBlock` with `LiveSetting`): the status row, a
    /// dialog's busy line, an error.
    pub fn status(text: impl Into<SharedString>, live: Live) -> Self {
        Self::text(text).live(live)
    }

    /// A heading (a dialog's title, a settings group). `level` starts at 1, as in HTML; AccessKit counts levels from 0
    /// like positions (its Windows adapter adds one for UIA's `Level`), so the node gets `level - 1`.
    pub fn heading(text: impl Into<SharedString>, level: usize) -> Self {
        let mut spec = Self::new(Role::Heading, text);
        spec.level = Some(level.saturating_sub(1));
        spec
    }

    /// A dialog's surface; add `.modal()` when it blocks the window behind it.
    pub fn dialog(title: impl Into<SharedString>) -> Self {
        Self::new(Role::Dialog, title)
    }

    /// A group of controls with a name (C#: a named `Border` or `StackPanel`: "Authentication", "Remote").
    pub fn group(name: impl Into<SharedString>) -> Self {
        Self::new(Role::Group, name)
    }

    /// C#: `AutomationProperties.HelpText` (the command's description, a check box's hint). Empty text is ignored.
    pub fn help(mut self, text: impl Into<SharedString>) -> Self {
        let text = text.into();
        self.help = (!text.is_empty()).then_some(text);
        self
    }

    /// The keyboard shortcut as shown ("Ctrl+Shift+F", "⇧⌘F"). C#: `AutomationProperties.AcceleratorKey`.
    pub fn shortcut(mut self, text: impl Into<SharedString>) -> Self {
        let text = text.into();
        self.shortcut = (!text.is_empty()).then_some(text);
        self
    }

    pub fn value(mut self, text: impl Into<SharedString>) -> Self {
        self.value = Some(text.into());
        self
    }

    /// The muted text an empty field shows.
    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        let text = text.into();
        self.placeholder = (!text.is_empty()).then_some(text);
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    pub fn toggled(mut self, on: bool) -> Self {
        self.toggled = Some(if on { Toggled::True } else { Toggled::False });
        self
    }

    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    /// Zero-based `index` of `count` (screen readers say "3 of 12").
    pub fn position(mut self, index: usize, count: usize) -> Self {
        self.position = Some((index, count));
        self
    }

    /// Announce changes of this element's text (C#: `AutomationProperties.LiveSetting`).
    pub fn live(mut self, live: Live) -> Self {
        self.flags.live = Some(live);
        self
    }

    /// The control does not react now (C#: `IsEnabled="False"`). Screen readers say "unavailable" / "dimmed".
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.flags.disabled = disabled;
        self
    }

    /// The dialog blocks the window behind it.
    pub fn modal(mut self) -> Self {
        self.flags.modal = true;
        self
    }

    pub fn read_only(mut self, read_only: bool) -> Self {
        self.flags.read_only = read_only;
        self
    }

    pub fn required(mut self, required: bool) -> Self {
        self.flags.required = required;
        self
    }

    /// Work runs in it (a dialog while it is busy).
    pub fn busy(mut self, busy: bool) -> Self {
        self.flags.busy = busy;
        self
    }

    pub fn role(&self) -> Role {
        self.role
    }

    pub fn name(&self) -> &SharedString {
        &self.name
    }

    pub fn help_text(&self) -> Option<&SharedString> {
        self.help.as_ref()
    }

    /// Writes everything into an AccessKit node (what [`AccessibleExt::a11y`] has GPUI do). For tests of the mapping.
    pub fn write_node(&self, node: &mut accesskit::Node) {
        if !self.name.is_empty() {
            node.set_label(self.name.to_string());
        }
        if let Some(help) = &self.help {
            node.set_description(help.to_string());
        }
        if let Some(shortcut) = &self.shortcut {
            node.set_keyboard_shortcut(shortcut.to_string());
        }
        if let Some(value) = &self.value {
            node.set_value(value.to_string());
        }
        if let Some(placeholder) = &self.placeholder {
            node.set_placeholder(placeholder.to_string());
        }
        if let Some(selected) = self.selected {
            node.set_selected(selected);
        }
        if let Some(toggled) = self.toggled {
            node.set_toggled(toggled);
        }
        if let Some(expanded) = self.expanded {
            node.set_expanded(expanded);
        }
        if let Some((index, count)) = self.position {
            if self.role != Role::ListBox {
                node.set_position_in_set(index);
            }
            node.set_size_of_set(count);
        }
        if let Some(level) = self.level {
            node.set_level(level);
        }
        self.flags.write(node);
    }
}

/// Applies an [`A11y`] to an element with an id (`div().id(...)`, a `Stateful<Div>`).
pub trait AccessibleExt: StatefulInteractiveElement + Sized {
    fn a11y(self, spec: A11y) -> Self {
        let A11y {
            role,
            name,
            help,
            shortcut,
            value,
            placeholder,
            selected,
            toggled,
            expanded,
            position,
            level,
            flags,
        } = spec;
        let mut element = self.role(role);
        if !name.is_empty() {
            element = element.aria_label(name);
        }
        if let Some(help) = help {
            element = element.aria_description(help);
        }
        if let Some(shortcut) = shortcut {
            element = element.aria_keyshortcuts(shortcut);
        }
        if let Some(value) = value {
            element = element.aria_value(value);
        }
        if let Some(placeholder) = placeholder {
            element = element.aria_placeholder(placeholder);
        }
        if let Some(selected) = selected {
            element = element.aria_selected(selected);
        }
        if let Some(toggled) = toggled {
            element = element.aria_toggled(toggled);
        }
        if let Some(expanded) = expanded {
            element = element.aria_expanded(expanded);
        }
        if let Some((index, count)) = position {
            if role != Role::ListBox {
                element = element.aria_position_in_set(index);
            }
            element = element.aria_size_of_set(count);
        }
        if let Some(level) = level {
            element = element.aria_level(level);
        }
        if flags.any() {
            // GPUI has no setter for these; the hook gets the element's own node (and runs only while a screen reader
            // is connected).
            element = element.a11y_synthetic_children(move |builder| flags.write(builder.parent_node()));
        }
        element
    }
}

impl<E: StatefulInteractiveElement> AccessibleExt for E {}

/// Text a screen reader reads (C#: every `TextBlock` is in the automation tree; in GPUI plain strings are not). `id`
/// must be unique among its siblings with ids; [`text_id`] makes one from the text.
pub fn text(id: impl Into<ElementId>, text: impl Into<SharedString>) -> gpui::Text {
    gpui::Text::new(id.into(), text.into())
}

/// An element id made from `kind` and the text itself, for texts that have no id of their own (hints, headings): two
/// different texts never share it. A changed text is a new node, so a live region announces it as it appears.
pub fn text_id(kind: &'static str, text: &str) -> ElementId {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    ElementId::NamedInteger(kind.into(), hasher.finish())
}

#[cfg(any(test, feature = "selfcheck"))]
pub mod testing {
    //! Reads the accessibility tree GPUI built for a test window (`Window::debug_a11y_tree_json`), so a test can
    //! assert names and roles the way a screen reader sees them.
    //!
    //! ```ignore
    //! let tree = A11yTree::of(cx);                 // activates accessibility once and draws a frame
    //! tree.expect(Role::Dialog, "New branch");
    //! assert_eq!(tree.focused().unwrap().name(), "Branch name");
    //! ```
    //!
    //! The dump has role, name, description, value, placeholder, keyboard shortcut, toggled, selected, expanded,
    //! position and size; not the live, disabled and modal flags (see the `uia` dump of `tools/gpui/capture.cs`).

    use std::collections::HashMap;

    use gpui::{Role, VisualTestContext};
    use serde_json::Value;

    #[derive(Clone, Debug, Default)]
    pub struct A11yNode {
        pub key: String,
        pub role: String,
        pub label: Option<String>,
        pub value: Option<String>,
        pub description: Option<String>,
        pub placeholder: Option<String>,
        pub shortcut: Option<String>,
        pub toggled: Option<String>,
        pub selected: Option<bool>,
        pub expanded: Option<bool>,
        pub position: Option<u64>,
        pub size: Option<u64>,
        pub children: Vec<String>,
    }

    impl A11yNode {
        /// What a screen reader says as the name: the label, or a text's value.
        pub fn name(&self) -> &str {
            if self.role == "Label" {
                self.value.as_deref().or(self.label.as_deref()).unwrap_or_default()
            } else {
                self.label.as_deref().unwrap_or_default()
            }
        }

        pub fn is(&self, role: Role) -> bool {
            self.role == format!("{role:?}")
        }
    }

    pub struct A11yTree {
        nodes: Vec<A11yNode>,
        by_key: HashMap<String, usize>,
        root: Option<String>,
        focus: Option<String>,
    }

    impl A11yTree {
        /// The tree of the window's latest frame. Activates accessibility (as a screen reader connecting does) and
        /// draws a frame first.
        pub fn of(cx: &mut VisualTestContext) -> Self {
            let json = cx.update(|window, _| window.debug_a11y_tree_json());
            if json.is_none() || !cx.update(|window, _| window.is_a11y_active()) {
                cx.simulate_accessibility_activation();
            }
            cx.run_until_parked();
            let json = cx
                .update(|window, _| window.debug_a11y_tree_json())
                .expect("no accessibility tree: accessibility is not active in this window");
            Self::parse(&json)
        }

        pub fn parse(json: &str) -> Self {
            let value: Value = serde_json::from_str(json).expect("the a11y dump is JSON");
            let mut nodes = Vec::new();
            let mut by_key = HashMap::new();
            if let Some(map) = value["nodes"].as_object() {
                for (key, node) in map {
                    let aria = &node["aria"];
                    let text = |name: &str| aria[name].as_str().map(str::to_string);
                    by_key.insert(key.clone(), nodes.len());
                    nodes.push(A11yNode {
                        key: key.clone(),
                        role: text("role").unwrap_or_default(),
                        label: text("label"),
                        value: text("value"),
                        description: text("description"),
                        placeholder: text("placeholder"),
                        shortcut: text("keyboard_shortcut"),
                        toggled: text("toggled"),
                        selected: aria["selected"].as_bool(),
                        expanded: aria["expanded"].as_bool(),
                        position: aria["position_in_set"].as_u64(),
                        size: aria["size_of_set"].as_u64(),
                        children: node["children"]
                            .as_array()
                            .map(|children| children.iter().filter_map(|c| c.as_str().map(str::to_string)).collect())
                            .unwrap_or_default(),
                    });
                }
            }
            let key = |name: &str| value[name].as_str().map(str::to_string);
            let focus = key("active_descendant_focus").or_else(|| key("gpui_focus"));
            Self { nodes, by_key, root: key("root"), focus }
        }

        pub fn nodes(&self) -> &[A11yNode] {
            &self.nodes
        }

        pub fn get(&self, key: &str) -> Option<&A11yNode> {
            self.by_key.get(key).map(|index| &self.nodes[*index])
        }

        /// Every node with this role.
        pub fn all(&self, role: Role) -> Vec<&A11yNode> {
            self.nodes.iter().filter(|node| node.is(role)).collect()
        }

        pub fn find(&self, role: Role, name: &str) -> Option<&A11yNode> {
            self.nodes.iter().find(|node| node.is(role) && node.name() == name)
        }

        /// The node with this role and name; panics with the whole tree (as role "name" lines) when there is none.
        #[track_caller]
        pub fn expect(&self, role: Role, name: &str) -> &A11yNode {
            self.find(role, name).unwrap_or_else(|| panic!("no {role:?} named {name:?} in\n{}", self.outline()))
        }

        /// The node a screen reader reports as focused (the active descendant when a list claims one).
        pub fn focused(&self) -> Option<&A11yNode> {
            self.focus.as_deref().and_then(|key| self.get(key))
        }

        /// The descendants of `node`, depth first.
        pub fn descendants(&self, node: &A11yNode) -> Vec<&A11yNode> {
            let mut out = Vec::new();
            let mut stack: Vec<&str> = node.children.iter().rev().map(String::as_str).collect();
            while let Some(key) = stack.pop() {
                if let Some(child) = self.get(key) {
                    out.push(child);
                    stack.extend(child.children.iter().rev().map(String::as_str));
                }
            }
            out
        }

        /// Nodes with a role a screen reader stops on and no name: what a review should catch.
        pub fn unnamed_controls(&self) -> Vec<&A11yNode> {
            const NAMED: [&str; 10] = [
                "Button",
                "CheckBox",
                "RadioButton",
                "ComboBox",
                "TextInput",
                "MultilineTextInput",
                "ListBox",
                "ListBoxOption",
                "Dialog",
                "Link",
            ];
            self.nodes.iter().filter(|node| NAMED.contains(&node.role.as_str()) && node.name().is_empty()).collect()
        }

        /// One line per node, indented by depth: `Role "name"`.
        pub fn outline(&self) -> String {
            let mut out = String::new();
            let mut stack: Vec<(&str, usize)> = self.root.as_deref().map(|root| vec![(root, 0)]).unwrap_or_default();
            while let Some((key, depth)) = stack.pop() {
                let Some(node) = self.get(key) else { continue };
                out.push_str(&format!("{}{} {:?}\n", "  ".repeat(depth), node.role, node.name()));
                stack.extend(node.children.iter().rev().map(|child| (child.as_str(), depth + 1)));
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flags_gpui_has_no_setter_for_reach_the_node() {
        let spec = A11y::status("Fetching…", Live::Polite).disabled(true).busy(true);
        let mut node = accesskit::Node::new(spec.role());
        spec.write_node(&mut node);
        assert_eq!(node.value(), Some("Fetching…"));
        assert_eq!(node.live(), Some(Live::Polite));
        assert!(node.is_disabled());
        assert!(node.is_busy());
        assert!(!node.is_modal());
    }

    #[test]
    fn a_command_gives_name_help_shortcut_and_state() {
        use sgd_workspace::commands::{CommandRegistry, CommandSpec};
        let mut registry = CommandRegistry::new(sgd_workspace::platform::OsFamily::Windows);
        registry
            .register(
                CommandSpec::new("demo.fetch", "Fetch")
                    .description("Download new commits from the remote")
                    .gesture("Primary+Shift+F"),
            )
            .unwrap();
        let command = registry.command("demo.fetch");
        let spec = A11y::command(command, None);
        let mut node = accesskit::Node::new(spec.role());
        spec.write_node(&mut node);
        assert_eq!(node.role(), Role::Button);
        assert_eq!(node.label(), Some("Fetch"));
        assert_eq!(node.description(), Some("Download new commits from the remote"));
        assert!(node.keyboard_shortcut().is_some_and(|text| text.contains('F')));
        assert!(node.is_disabled(), "a command without a handler cannot run");
    }

    #[test]
    fn a_list_row_has_its_place_and_selection() {
        let spec = A11y::option("Work", 2, 5, true);
        let mut node = accesskit::Node::new(spec.role());
        spec.write_node(&mut node);
        assert_eq!(node.position_in_set(), Some(2), "zero-based: screen readers say 3 of 5");
        assert_eq!(node.size_of_set(), Some(5));
        assert_eq!(node.is_selected(), Some(true));
    }

    #[test]
    fn empty_help_and_shortcuts_are_left_out() {
        let spec = A11y::button("Close").help("").shortcut("");
        assert!(spec.help_text().is_none());
        let mut node = accesskit::Node::new(spec.role());
        spec.write_node(&mut node);
        assert!(node.description().is_none());
        assert!(node.keyboard_shortcut().is_none());
    }
}
