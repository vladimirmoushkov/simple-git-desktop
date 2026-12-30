//! Port of `Desktop/Platform/Shell/`: opening folders, files, terminals, editors and links with the OS.
//!
//! `LaunchPlanner` (in `sgd_workspace`) builds the command lines; `PlannedShellLauncher` runs them through a
//! `StepRunner` (`process_launcher`).
//! `ShellLauncher.cs` (`ShellLauncher.Create()`) is `PlannedShellLauncher::current()`.

mod planned_shell_launcher;
mod process_launcher;

pub use planned_shell_launcher::PlannedShellLauncher;
pub use process_launcher::{
    OsStepRunner, StepRunner, full_path, require_file, require_folder, require_item, require_web_uri,
};
