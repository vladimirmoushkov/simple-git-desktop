using SimpleGit.Workspace.Platform;

namespace SimpleGit.Workspace.Settings;

/// <summary>
/// Where the settings live. <paramref name="ImportFrom"/> is R32's settings file, read once (never written) on the
/// first run on Windows so R32 stays usable side by side.
/// </summary>
public sealed record SettingsLocation(string File, string? ImportFrom = null)
{
    public const string OverrideVariable = "SIMPLE_GIT_DESKTOP_SETTINGS_PATH";

    /// <summary>The location for this process: the override variable, else the per-OS default.</summary>
    public static SettingsLocation Resolve() => Resolve(Environment.GetEnvironmentVariable, OsInfo.Current,
        Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData));

    /// <summary>
    /// <list type="bullet">
    /// <item><c>SIMPLE_GIT_DESKTOP_SETTINGS_PATH</c> when it is fully qualified (no import).</item>
    /// <item>Windows: <c>%LOCALAPPDATA%\GitWorktreeClient\desktop-settings.json</c>, importing R32's <c>settings.json</c>.</item>
    /// <item>macOS: <c>~/Library/Application Support/SimpleGitDesktop/settings.json</c>.</item>
    /// <item>Linux: <c>$XDG_CONFIG_HOME/SimpleGitDesktop/settings.json</c>, default <c>~/.config</c>.</item>
    /// </list>
    /// </summary>
    public static SettingsLocation Resolve(Func<string, string?> environment, OsFamily os, string home, string localAppData)
    {
        var overridePath = environment(OverrideVariable);
        if (!string.IsNullOrWhiteSpace(overridePath) && Path.IsPathFullyQualified(overridePath))
            return new SettingsLocation(overridePath);
        switch (os)
        {
            case OsFamily.Windows:
                var folder = Path.Combine(localAppData, "SimpleGitDesktop");
                return new SettingsLocation(Path.Combine(folder, "desktop-settings.json"), Path.Combine(folder, "settings.json"));
            case OsFamily.MacOS:
                return new SettingsLocation(Path.Combine(home, "Library", "Application Support", "SimpleGitDesktop", "settings.json"));
            default:
                var config = environment("XDG_CONFIG_HOME") is { Length: > 0 } xdg && Path.IsPathRooted(xdg)
                    ? xdg : Path.Combine(home, ".config");
                return new SettingsLocation(Path.Combine(config, "SimpleGitDesktop", "settings.json"));
        }
    }
}

/// <summary>A settings file that could not be used as it was; <paramref name="PreservedPath"/> holds the original.</summary>
public sealed record SettingsProblem(string Message, string? PreservedPath);
