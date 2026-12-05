namespace GitWorktreeClient.Workspace.Platform;

// Platform adapter contracts. Implementations live in the frontend (src/GitWorktreeClient.Desktop/Platform), one small
// adapter per concern and per OS. Nothing in Workspace knows which OS it runs on except through these.

/// <summary>The OS family, for gesture text (Ctrl on Windows and Linux, Cmd on macOS) and per-OS wording.</summary>
public enum OsFamily { Windows, MacOS, Linux }

public static class OsInfo
{
    public static OsFamily Current { get; } = OperatingSystem.IsWindows() ? OsFamily.Windows
        : OperatingSystem.IsMacOS() ? OsFamily.MacOS : OsFamily.Linux;

    /// <summary>"Explorer", "Finder" or "the file manager", for menu text.</summary>
    public static string FileManagerName(OsFamily os) => os switch
    {
        OsFamily.Windows => "Explorer",
        OsFamily.MacOS => "Finder",
        _ => "the file manager"
    };
}

/// <summary>Finds the Git executable (git.exe from Git for Windows, /usr/bin/git, Homebrew, ...).</summary>
public interface IGitDiscovery
{
    string? FindGit();
    IReadOnlyList<string> Candidates();
}

/// <summary>Environment for credential helpers and SSH agents (SSH_AUTH_SOCK, GCM, askpass) passed to Git.</summary>
public interface ICredentialEnvironment
{
    IReadOnlyDictionary<string, string> GitEnvironment();
}

/// <summary>Watches a checkout so the workspace can refresh after external edits.</summary>
public interface IFileWatcher
{
    IDisposable Watch(string directory, Action<string> changed);
}

public interface IClipboardService
{
    Task SetTextAsync(string text);
}

/// <summary>A launch that could not be started (no file manager, no terminal, missing path).</summary>
public sealed class ShellLaunchException(string message, Exception? inner = null) : Exception(message, inner);

/// <summary>
/// Opens folders, files, terminals and links with the OS. Every method starts the process off the calling thread and
/// completes when it has been started; failures throw <see cref="ShellLaunchException"/> with a user-facing message.
/// </summary>
public interface IShellLauncher
{
    /// <summary>Opens a folder in Explorer, Finder or the Linux file manager.</summary>
    Task OpenFolderAsync(string path);

    /// <summary>Opens the containing folder with the file selected where the file manager supports it.</summary>
    Task RevealFileAsync(string path);

    /// <summary>Opens a terminal whose working directory is <paramref name="directory"/>.</summary>
    Task OpenTerminalAsync(string directory);

    /// <summary>Opens a file with its default application.</summary>
    Task OpenFileAsync(string path);

    /// <summary>Opens an http(s) link in the default browser.</summary>
    Task OpenUriAsync(Uri uri);

    /// <summary>
    /// Opens <paramref name="path"/> with a specific program (the editor chosen in Settings). Arguments are passed one by
    /// one, never through a shell. Added by the history feature; launchers may override it.
    /// </summary>
    Task OpenWithAsync(string program, string path) => Task.Run(() =>
    {
        if (!File.Exists(program))
            throw new ShellLaunchException($"The editor {program} does not exist. Choose another one in Settings.");
        var info = new System.Diagnostics.ProcessStartInfo(program) { UseShellExecute = false };
        info.ArgumentList.Add(path);
        try
        {
            using var process = System.Diagnostics.Process.Start(info);
        }
        catch (Exception ex) when (ex is System.ComponentModel.Win32Exception or InvalidOperationException)
        {
            throw new ShellLaunchException($"Unable to start {Path.GetFileName(program)}: {ex.Message}", ex);
        }
    });

    /// <summary>The launcher can run a command in a new terminal window (<see cref="RunInTerminalAsync"/>).</summary>
    bool CanRunInTerminal => false;

    /// <summary>
    /// Runs <paramref name="program"/> with <paramref name="arguments"/> in a new terminal window that stays open, with
    /// <paramref name="directory"/> as its working directory (R32's "Show commit in Terminal").
    /// </summary>
    Task RunInTerminalAsync(string directory, string program, IReadOnlyList<string> arguments) =>
        Task.FromException(new ShellLaunchException("Running a command in a terminal is not supported on this system."));
}

/// <summary>A file type filter for the pickers: a name and glob patterns such as <c>*.exe</c>.</summary>
public sealed record FileFilter(string Name, IReadOnlyList<string> Patterns);

/// <summary>Native file and folder pickers. They return null when the user cancels.</summary>
public interface IFilePicker
{
    Task<string?> PickFolderAsync(string title, string? startDirectory = null);
    Task<string?> PickFileAsync(string title, string? startDirectory = null, IReadOnlyList<FileFilter>? filters = null);
    Task<string?> PickSaveFileAsync(string title, string? suggestedName = null, string? startDirectory = null,
        IReadOnlyList<FileFilter>? filters = null);
}

public enum ThemePreference { System, Light, Dark }

/// <summary>Reports the OS light/dark preference and its changes (raised on the UI thread).</summary>
public interface IThemeSource
{
    bool IsDark { get; }
    event Action? Changed;
}

/// <summary>Applies the user's theme choice; with <see cref="ThemePreference.System"/> it follows the OS live.</summary>
public interface IThemeService : IThemeSource
{
    ThemePreference Preference { get; set; }
}

public enum ChromeKind
{
    /// <summary>Custom minimize/maximize/close at the right (Windows; Linux with client decorations).</summary>
    CustomRight,
    /// <summary>Native traffic lights at the left (macOS).</summary>
    NativeLeft,
    /// <summary>System frame above the title row (Linux without client decorations).</summary>
    SystemFrame
}

/// <summary>Window chrome placement for the title row.</summary>
public interface IWindowChrome
{
    ChromeKind Kind { get; }
    /// <summary>Space to leave at the left of the title row (traffic lights).</summary>
    double LeadingInset { get; }
}

/// <summary>The adapters a frontend hands to the shell.</summary>
public sealed record PlatformServices(
    IGitDiscovery Git,
    IShellLauncher Shell,
    IClipboardService Clipboard,
    IFilePicker Files,
    IThemeService Theme,
    IWindowChrome Chrome);
