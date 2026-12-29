//! Application logic without rendering: settings, commands, rules, formatting, the operation tracker, dialogs'
//! models, workflows and view models as GPUI entities. Port of `src/SimpleGit.Workspace` (see docs/RUST.md).

pub mod blame_state;
pub mod caching;
pub mod commands;
pub mod comparison;
pub mod dialogs;
pub mod file_view;
pub mod formatting;
pub mod header;
pub mod latency;
pub mod operations;
pub mod platform;
pub mod secret;
pub mod selectors;
pub mod settings;
pub mod shell;
pub mod signin;
pub mod syntax;
pub mod threading;
pub mod workflow;

/// A UI-thread callback: a command's or a notice button's action.
pub type Handler = std::rc::Rc<dyn Fn(&mut gpui::Window, &mut gpui::App)>;
