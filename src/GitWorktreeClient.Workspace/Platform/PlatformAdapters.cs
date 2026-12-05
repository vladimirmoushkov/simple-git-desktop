namespace GitWorktreeClient.Workspace.Platform;

// Platform adapter contracts. Implementations live in each frontend (Windows, macOS, Linux).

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

/// <summary>Opens a folder in the file manager or a terminal at a path.</summary>
public interface IShellLauncher
{
    void OpenFolder(string path);
    void OpenTerminal(string path);
    void OpenFile(string path);
}

public enum ThemePreference { System, Light, Dark }

/// <summary>Reports the OS light/dark preference and its changes.</summary>
public interface IThemeSource
{
    bool IsDark { get; }
    event Action? Changed;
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
