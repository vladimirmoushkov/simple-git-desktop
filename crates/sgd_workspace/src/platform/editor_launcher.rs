//! Port of `Platform/EditorLauncher.cs`.

use super::ShellLaunchError;

/// Opens a file in a text editor: the one chosen in Settings, or the OS default (`LaunchPlanner::open_in_editor`).
/// The desktop shell launcher implements it too; the settings feature reaches it through `open_in_editor`.
/// C#: `IEditorLauncher` (`EditorLauncher.cs`).
pub trait EditorLauncher: Send + Sync {
    /// Starts the editor (blocking: call it with `cx.background_spawn`); failures are a `ShellLaunchError`.
    fn open_in_editor(&self, editor_path: Option<&str>, file: &str) -> Result<(), ShellLaunchError>;
}
