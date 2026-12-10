//! Application logic without rendering: settings, commands, rules, formatting, the operation tracker, dialogs'
//! models, workflows and view models as GPUI entities. Port of `src/SimpleGit.Workspace` (see docs/RUST.md).

pub mod caching;
pub mod commands;
pub mod formatting;
pub mod latency;
pub mod platform;
pub mod settings;
pub mod shell;
pub mod threading;
pub mod workflow;
