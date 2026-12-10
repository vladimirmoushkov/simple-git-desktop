//! Application logic without rendering: settings, commands, rules, formatting, the operation tracker, dialogs'
//! models, workflows and view models as GPUI entities. Port of `src/SimpleGit.Workspace` (see docs/RUST.md).

pub mod dialogs;
pub mod latency;
pub mod operations;

/// A UI-thread callback: a command's or a notice button's action.
pub type Handler = std::rc::Rc<dyn Fn(&mut gpui::Window, &mut gpui::App)>;
