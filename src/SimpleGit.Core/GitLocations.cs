using System.Diagnostics;
using System.Text;
using System.Text.Json;
using LibGit2Sharp;
using Version = System.Version;

namespace SimpleGit.Core;

/// <summary>
/// Where the selected Git reads its system and global configuration and attributes, as reported by
/// <c>git var -l</c> (Git 2.42+). The native fast paths need it to read the same files as Git, on every
/// platform and for every installation (Git for Windows, distribution packages, Homebrew, Xcode tools).
/// </summary>
internal sealed record GitLocations(string? AttributesSystem, string? AttributesGlobal, string? ConfigSystem,
    IReadOnlyList<string> ConfigGlobal, Version? GitVersion = null)
{
    /// <summary>"git version 2.46.2.windows.1" → 2.46.2.</summary>
    public static Version? ParseVersion(string text)
    {
        var match = System.Text.RegularExpressions.Regex.Match(text, @"git version (\d+)\.(\d+)(?:\.(\d+))?");
        return match.Success
            ? new System.Version(int.Parse(match.Groups[1].Value), int.Parse(match.Groups[2].Value), match.Groups[3].Success ? int.Parse(match.Groups[3].Value) : 0)
            : null;
    }

    public static GitLocations? Parse(string output)
    {
        string? attributesSystem = null, attributesGlobal = null, configSystem = null;
        Version? version = null;
        var global = new List<string>();
        foreach (var line in output.Split('\n'))
        {
            var text = line.TrimEnd('\r');
            static string Value(string entry) => entry[(entry.IndexOf('=') + 1)..];
            if (text.StartsWith("GIT_ATTR_SYSTEM=", StringComparison.Ordinal))
                attributesSystem = Value(text);
            else if (text.StartsWith("GIT_ATTR_GLOBAL=", StringComparison.Ordinal))
                attributesGlobal = Value(text);
            else if (text.StartsWith("GIT_CONFIG_SYSTEM=", StringComparison.Ordinal))
                configSystem = Value(text);
            else if (text.StartsWith("GIT_CONFIG_GLOBAL=", StringComparison.Ordinal))
                global.Add(Value(text));
            else if (text.StartsWith("git version ", StringComparison.Ordinal))
                version = ParseVersion(text);
        }
        return attributesSystem == null || configSystem == null || global.Count == 0
            ? null
            : new GitLocations(Normalize(attributesSystem), attributesGlobal == null ? null : Normalize(attributesGlobal),
                Normalize(configSystem), global.Select(Normalize).ToArray(), version);
    }

    private static string Normalize(string path) =>
        Path.GetFullPath(OperatingSystem.IsWindows() ? path.Replace('/', '\\') : path);
}

/// <summary>
/// Resolves <see cref="GitLocations"/> without blocking reads: until the answer is known the native
/// paths decline (Git's command line answers instead). Git for Windows' layout is known without a
/// process and confirmed in the background; elsewhere the answer of an earlier run is reused from a
/// small cache file keyed by the executable, HOME and XDG_CONFIG_HOME, and confirmed in the background
/// (<see cref="CachePath(Func{string, string?})"/> says where the file is).
/// </summary>
internal sealed class GitLocationResolver(string executable, IReadOnlyDictionary<string, string>? environment,
    Func<string, IReadOnlyList<string>, CancellationToken, Task<string?>> runGit)
{
    private readonly object _gate = new();
    private GitLocations? _locations;
    private Task? _confirmation;
    private bool _confirmed;

    /// <summary>The locations if known now; otherwise null and a background resolution is started.</summary>
    public GitLocations? Current
    {
        get
        {
            lock (_gate)
            {
                if (_locations == null && !_confirmed)
                    _locations = Predicted();
                _confirmation ??= Task.Run(ConfirmAsync);
                return _locations;
            }
        }
    }

    /// <summary>Waits for <c>git var</c> (tests and the benchmark use this to start from a known state).</summary>
    public async Task<GitLocations?> ConfirmedAsync()
    {
        _ = Current;
        Task? confirmation;
        lock (_gate)
            confirmation = _confirmation;
        if (confirmation != null)
            await confirmation.ConfigureAwait(false);
        lock (_gate)
            return _locations;
    }

    private GitLocations? Predicted()
    {
        if (GitInstallation.WindowsRoot(executable) is { } root)
        {
            // Git for Windows: system files under <root>\etc; global files under HOME (or USERPROFILE).
            var home = Variable("HOME") is { Length: > 0 } configured ? configured : Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            var xdg = Variable("XDG_CONFIG_HOME") is { Length: > 0 } x ? x : Path.Combine(home, ".config");
            return new GitLocations(Path.Combine(root, "etc", "gitattributes"), Path.Combine(xdg, "git", "attributes"),
                Path.Combine(root, "etc", "gitconfig"), [Path.Combine(xdg, "git", "config"), Path.Combine(home, ".gitconfig")]);
        }
        return ReadCache();
    }

    private async Task ConfirmAsync()
    {
        try
        {
            var output = await runGit(Path.GetTempPath(), ["var", "-l"], CancellationToken.None).ConfigureAwait(false);
            var version = await runGit(Path.GetTempPath(), ["version"], CancellationToken.None).ConfigureAwait(false);
            var confirmed = output == null ? null : GitLocations.Parse(output + "\n" + version?.Trim());
            lock (_gate)
            {
                _locations = confirmed;
                _confirmed = true;
            }
            if (confirmed != null)
                WriteCache(confirmed);
        }
        catch (Exception ex) when (ex is GitException or IOException or UnauthorizedAccessException or InvalidOperationException)
        {
            lock (_gate)
            {
                _locations = null;
                _confirmed = true;
            }
        }
    }

    private string? Variable(string key) => environment?.GetValueOrDefault(key) ?? Environment.GetEnvironmentVariable(key);

    private string CacheKey()
    {
        var info = new FileInfo(executable);
        return string.Join('\n', executable, info.Exists ? info.Length : -1, info.Exists ? info.LastWriteTimeUtc.Ticks : 0,
            Variable("HOME"), Variable("XDG_CONFIG_HOME"), Variable("PREFIX"));
    }

    /// <summary>The variable that moves the settings file (Workspace's <c>SettingsLocation.OverrideVariable</c>).</summary>
    internal const string SettingsPathVariable = "SIMPLE_GIT_DESKTOP_SETTINGS_PATH";

    internal const string CacheFileName = "git-locations-v1.json";

    /// <summary>
    /// Next to the settings file when <c>SIMPLE_GIT_DESKTOP_SETTINGS_PATH</c> names one (fully qualified, as for the
    /// settings), so an isolated run writes nothing under the user's application data; otherwise
    /// <c>SimpleGitDesktop</c> under the local application-data folder.
    /// </summary>
    internal static string CachePath(Func<string, string?> variable)
    {
        if (variable(SettingsPathVariable) is { } settings && !string.IsNullOrWhiteSpace(settings) &&
            Path.IsPathFullyQualified(settings) && Path.GetDirectoryName(settings) is { Length: > 0 } folder)
            return Path.Combine(folder, CacheFileName);
        return Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData, Environment.SpecialFolderOption.DoNotVerify) is { Length: > 0 } data
                ? data : Path.GetTempPath(), "SimpleGitDesktop", CacheFileName);
    }

    private string CachePath() => CachePath(Variable);

    private GitLocations? ReadCache()
    {
        try
        {
            var path = CachePath();
            if (!File.Exists(path))
                return null;
            using var document = JsonDocument.Parse(File.ReadAllText(path));
            if (!document.RootElement.TryGetProperty(CacheKey(), out var entry))
                return null;
            return GitLocations.Parse(entry.GetString() ?? "");
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or JsonException or InvalidOperationException)
        {
            return null;
        }
    }

    private void WriteCache(GitLocations locations)
    {
        try
        {
            var path = CachePath();
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            var entries = new Dictionary<string, string>(StringComparer.Ordinal);
            if (File.Exists(path))
            {
                try
                {
                    using var document = JsonDocument.Parse(File.ReadAllText(path));
                    foreach (var property in document.RootElement.EnumerateObject().Take(16))
                        entries[property.Name] = property.Value.GetString() ?? "";
                }
                catch (JsonException) { }
            }
            var text = new StringBuilder();
            text.Append($"GIT_ATTR_SYSTEM={locations.AttributesSystem}\n");
            if (locations.AttributesGlobal != null)
                text.Append($"GIT_ATTR_GLOBAL={locations.AttributesGlobal}\n");
            text.Append($"GIT_CONFIG_SYSTEM={locations.ConfigSystem}\n");
            foreach (var global in locations.ConfigGlobal)
                text.Append($"GIT_CONFIG_GLOBAL={global}\n");
            if (locations.GitVersion != null)
                text.Append($"git version {locations.GitVersion}\n");
            entries[CacheKey()] = text.ToString();
            var temporary = path + "." + Environment.ProcessId + ".tmp";
            File.WriteAllText(temporary, JsonSerializer.Serialize(entries));
            File.Move(temporary, path, overwrite: true);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            // The cache only saves one process start at the next launch.
        }
    }
}

/// <summary>Installation layout facts shared by discovery, the read client and the location resolver.</summary>
internal static class GitInstallation
{
    /// <summary>Root of a Git for Windows installation that <paramref name="executable"/> belongs to.</summary>
    public static string? WindowsRoot(string executable)
    {
        if (!OperatingSystem.IsWindows())
            return null;
        var directory = Path.GetDirectoryName(executable);
        var name = Path.GetFileName(directory);
        // cmd\git.exe (wrapper), bin\git.exe (wrapper) or <mingw>\bin\git.exe (the real binary).
        var root = name is not null && (name.Equals("cmd", StringComparison.OrdinalIgnoreCase) || name.Equals("bin", StringComparison.OrdinalIgnoreCase))
            ? Path.GetDirectoryName(directory) : null;
        if (root != null && name!.Equals("bin", StringComparison.OrdinalIgnoreCase) &&
            Path.GetFileName(root) is { } mingw && MingwDirectories.Contains(mingw, StringComparer.OrdinalIgnoreCase))
            root = Path.GetDirectoryName(root);
        return root != null && File.Exists(Path.Combine(root, "git-bash.exe")) && Directory.Exists(Path.Combine(root, "etc"))
            ? root : null;
    }

    public static readonly string[] MingwDirectories = ["ucrt64", "mingw64", "clangarm64", "mingw32"];
}

/// <summary>
/// Keeps libgit2's process-wide configuration search paths equal to the selected Git's. libgit2 guesses
/// /etc (Unix) or the registered Git for Windows (Windows); Homebrew, Xcode or a second Git for Windows
/// read other files. Returns false when the files cannot be expressed as libgit2 search paths.
/// </summary>
internal static class LibGit2Search
{
    private static readonly object Gate = new();
    private static string? _system, _global, _xdg;

    /// <summary>Increments whenever the search paths change, so cached handles reopen.</summary>
    public static int Generation { get; private set; }

    public static bool TryAlign(GitLocations locations)
    {
        if (locations.ConfigSystem is not { } system || !Path.GetFileName(system).Equals("gitconfig", StringComparison.Ordinal))
            return false;
        var home = locations.ConfigGlobal.FirstOrDefault(path => Path.GetFileName(path) == ".gitconfig");
        var xdg = locations.ConfigGlobal.FirstOrDefault(path => Path.GetFileName(path) == "config" &&
                                                               Path.GetFileName(Path.GetDirectoryName(path)) == "git");
        if (home == null || xdg == null || locations.ConfigGlobal.Count != 2)
            return false;
        var systemDirectory = Path.GetDirectoryName(system)!;
        var homeDirectory = Path.GetDirectoryName(home)!;
        var xdgDirectory = Path.GetDirectoryName(xdg)!;
        lock (Gate)
        {
            if (_system == systemDirectory && _global == homeDirectory && _xdg == xdgDirectory)
                return true;
            try
            {
                if (_system != null && (_system != systemDirectory || _global != homeDirectory || _xdg != xdgDirectory))
                    return false; // Another Git in this process needs different files; keep the first.
                GlobalSettings.SetConfigSearchPaths(ConfigurationLevel.System, systemDirectory);
                GlobalSettings.SetConfigSearchPaths(ConfigurationLevel.Global, homeDirectory);
                GlobalSettings.SetConfigSearchPaths(ConfigurationLevel.Xdg, xdgDirectory);
                _system = systemDirectory;
                _global = homeDirectory;
                _xdg = xdgDirectory;
                Generation++;
                return true;
            }
            catch (Exception ex) when (ex is LibGit2SharpException or DllNotFoundException or TypeInitializationException)
            {
                return false;
            }
        }
    }
}
