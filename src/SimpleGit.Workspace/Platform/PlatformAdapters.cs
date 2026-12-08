namespace SimpleGit.Workspace.Platform;

// Platform adapter contracts. Implementations live in the frontend (src/SimpleGit.Desktop/Platform), one small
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

/// <summary>
/// Watches folder trees so the workspace can tell whether anything changed since the last status read (an unchanged
/// checkout is not read again when the window is activated).
/// </summary>
public interface IFileWatcher
{
    /// <summary>
    /// Watches <paramref name="directory"/> and everything below it. <paramref name="changed"/> receives, on any thread, the
    /// full path of each entry created, written, deleted or renamed (both names of a rename), and null when events may
    /// have been lost (the event buffer overflowed, the watcher failed): anything may then have changed. Throws when the
    /// folder cannot be watched. Dispose the result to stop.
    /// </summary>
    IDisposable Watch(string directory, Action<string?> changed);
}

public interface IClipboardService
{
    Task SetTextAsync(string text);
}

/// <summary>An HTTP answer: the status code and the body as text.</summary>
public sealed record HttpTextResponse(int StatusCode, string Body);

/// <summary>
/// The app's only network access of its own (Git's traffic is Git's): one HTTPS GET of a public JSON document, for the
/// update check (<see cref="Settings.UpdateCheck"/>). It sends the given User-Agent and Accept headers and nothing else:
/// no cookies, no credentials, no other headers. Only the desktop app's own start hands one to the shell; tests,
/// self-checks and renders never get one, so they never reach the network.
/// </summary>
public interface IHttpFetcher
{
    /// <summary>
    /// GETs <paramref name="uri"/> (https only) and returns the answer, whatever its status. Throws when there is no answer
    /// (offline, a refused connection, a TLS failure: <see cref="HttpRequestException"/>) or when
    /// <paramref name="token"/> is cancelled, which is how the caller's time limit ends it.
    /// </summary>
    Task<HttpTextResponse> GetTextAsync(Uri uri, string userAgent, string accept, CancellationToken token);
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

/// <summary>The adapters a frontend hands to the shell. Without <see cref="Watcher"/> every activation reads the status.</summary>
public sealed record PlatformServices(
    IGitDiscovery Git,
    IShellLauncher Shell,
    IClipboardService Clipboard,
    IFilePicker Files,
    IThemeService Theme,
    IWindowChrome Chrome,
    IFileWatcher? Watcher = null);
