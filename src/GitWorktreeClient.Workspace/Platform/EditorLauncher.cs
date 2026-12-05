namespace GitWorktreeClient.Workspace.Platform;

/// <summary>
/// Opens a file in a text editor: the one chosen in Settings, or the OS default (<see cref="LaunchPlanner.OpenInEditor"/>).
/// The desktop shell launcher implements it; features reach it through <c>SettingsFeature.OpenInEditorAsync</c>.
/// </summary>
public interface IEditorLauncher
{
    /// <summary>Starts the editor off the calling thread; failures throw <see cref="ShellLaunchException"/>.</summary>
    Task OpenInEditorAsync(string? editorPath, string file);
}
