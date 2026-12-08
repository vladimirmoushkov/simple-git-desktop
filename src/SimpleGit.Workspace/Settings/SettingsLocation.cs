using SimpleGit.Workspace.Platform;

namespace SimpleGit.Workspace.Settings;

/// <summary>
/// Where the settings live, and what a first run imports when <paramref name="File"/> does not exist yet: the settings
/// of the pre-release builds (<paramref name="PreReleaseImport"/>), else R32's (<paramref name="R32Import"/>, Windows).
/// Each is read once and never written, moved or deleted, so the older builds stay usable side by side.
/// </summary>
public sealed record SettingsLocation(string File, string? R32Import = null, string? PreReleaseImport = null)
{
    /// <summary>Moves the settings file; Core then keeps its Git-locations cache next to it (<c>GitLocationResolver.CachePath</c>).</summary>
    public const string OverrideVariable = "SIMPLE_GIT_DESKTOP_SETTINGS_PATH";

    /// <summary>The settings folder on every OS; it holds <see cref="FileName"/>.</summary>
    public const string Folder = "SimpleGitDesktop";
    public const string FileName = "settings.json";

    /// <summary>The pre-release builds' folder; on Windows R32 keeps its settings.json in the same folder.</summary>
    public const string PreReleaseFolder = "GitWorktreeClient";
    /// <summary>The pre-release builds' file on Windows (elsewhere it is settings.json).</summary>
    public const string PreReleaseWindowsFile = "desktop-settings.json";

    /// <summary>The location for this process: the override variable, else the per-OS default.</summary>
    public static SettingsLocation Resolve() => Resolve(Environment.GetEnvironmentVariable, OsInfo.Current,
        Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData));

    /// <summary>
    /// <list type="bullet">
    /// <item><c>SIMPLE_GIT_DESKTOP_SETTINGS_PATH</c> when it is fully qualified (no import).</item>
    /// <item>Windows: <c>%LOCALAPPDATA%\SimpleGitDesktop\settings.json</c>; imports the pre-release <see cref="PreReleaseWindowsFile"/>, else R32's <see cref="FileName"/>, both in <see cref="PreReleaseFolder"/>.</item>
    /// <item>macOS: <c>~/Library/Application Support/SimpleGitDesktop/settings.json</c>; imports the pre-release file beside it.</item>
    /// <item>Linux: <c>$XDG_CONFIG_HOME/SimpleGitDesktop/settings.json</c>, default <c>~/.config</c>; imports the pre-release file beside it.</item>
    /// </list>
    /// </summary>
    public static SettingsLocation Resolve(Func<string, string?> environment, OsFamily os, string home, string localAppData)
    {
        var overridePath = environment(OverrideVariable);
        if (!string.IsNullOrWhiteSpace(overridePath) && Path.IsPathFullyQualified(overridePath))
            return new SettingsLocation(overridePath);
        var root = os switch
        {
            OsFamily.Windows => localAppData,
            OsFamily.MacOS => Path.Combine(home, "Library", "Application Support"),
            _ => environment("XDG_CONFIG_HOME") is { Length: > 0 } xdg && Path.IsPathRooted(xdg) ? xdg : Path.Combine(home, ".config"),
        };
        var file = Path.Combine(root, Folder, FileName);
        var old = Path.Combine(root, PreReleaseFolder);
        return os == OsFamily.Windows
            ? new SettingsLocation(file, R32Import: Path.Combine(old, FileName), PreReleaseImport: Path.Combine(old, PreReleaseWindowsFile))
            : new SettingsLocation(file, PreReleaseImport: Path.Combine(old, FileName));
    }
}

/// <summary>A settings file that could not be used as it was; <paramref name="PreservedPath"/> holds the original.</summary>
public sealed record SettingsProblem(string Message, string? PreservedPath);
