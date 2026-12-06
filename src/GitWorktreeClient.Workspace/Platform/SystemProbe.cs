namespace GitWorktreeClient.Workspace.Platform;

/// <summary>
/// The read-only view of the machine that tool discovery and launch planning use: files, folders, environment
/// variables and well-known folders, with the path rules of one OS. The real probe reads this machine; tests use a fake
/// file system for any OS, so discovery for macOS and Linux is checked on Windows too.
/// </summary>
public interface ISystemProbe
{
    OsFamily Os { get; }
    bool FileExists(string path);
    bool DirectoryExists(string path);

    /// <summary>Sub-folders of <paramref name="path"/> whose name matches <paramref name="pattern"/> (<c>*</c> wildcards).</summary>
    IEnumerable<string> Directories(string path, string pattern);

    string? Environment(string name);

    /// <summary>A well-known folder ("" when the OS has none).</summary>
    string Folder(KnownFolder folder);

    /// <summary>Windows named pipes (names only, without <c>\\.\pipe\</c>); empty elsewhere.</summary>
    IReadOnlyList<string> NamedPipes();

    /// <summary>
    /// The path with every symbolic link resolved (merged-/usr systems: <c>/bin/git</c> is <c>/usr/bin/git</c>), for
    /// recognizing one file under two names. The path itself when it cannot be resolved.
    /// </summary>
    string RealPath(string path) => path;
}

public enum KnownFolder { Home, LocalAppData, ProgramFiles, ProgramFilesX86, System, Windows }

/// <summary>Path rules of an OS, independent of the OS the code runs on (so tests can simulate any of them).</summary>
public static class OsPaths
{
    public static char Separator(OsFamily os) => os == OsFamily.Windows ? '\\' : '/';

    public static char ListSeparator(OsFamily os) => os == OsFamily.Windows ? ';' : ':';

    public static StringComparer Comparer(OsFamily os) =>
        os == OsFamily.Linux ? StringComparer.Ordinal : StringComparer.OrdinalIgnoreCase;

    public static string Join(OsFamily os, params string[] parts)
    {
        var separator = Separator(os);
        var result = "";
        foreach (var raw in parts)
        {
            if (string.IsNullOrEmpty(raw))
                continue;
            var part = os == OsFamily.Windows ? raw.Replace('/', '\\') : raw;
            if (result.Length == 0)
                result = part;
            else
                result = result.TrimEnd(separator) + separator + part.TrimStart(separator);
        }
        return result;
    }

    /// <summary>Windows: a drive path (<c>C:\…</c>) or a UNC path; elsewhere: starts with <c>/</c>.</summary>
    public static bool IsAbsolute(OsFamily os, string? path)
    {
        if (string.IsNullOrWhiteSpace(path))
            return false;
        if (os != OsFamily.Windows)
            return path[0] == '/';
        return path.Length >= 3 && char.IsAsciiLetter(path[0]) && path[1] == ':' && path[2] is '\\' or '/'
               || path.StartsWith(@"\\", StringComparison.Ordinal);
    }

    public static string? Parent(OsFamily os, string path)
    {
        var trimmed = path.TrimEnd(Separator(os), '/');
        var index = trimmed.LastIndexOfAny(os == OsFamily.Windows ? ['\\', '/'] : ['/']);
        if (index < 0)
            return null;
        if (index == 0)
            return os == OsFamily.Windows ? null : "/";
        var parent = trimmed[..index];
        return os == OsFamily.Windows && parent.Length == 2 && parent[1] == ':' ? parent + '\\' : parent;
    }

    public static string FileName(OsFamily os, string path)
    {
        var trimmed = path.TrimEnd(Separator(os), '/');
        var index = trimmed.LastIndexOfAny(os == OsFamily.Windows ? ['\\', '/'] : ['/']);
        return index < 0 ? trimmed : trimmed[(index + 1)..];
    }

    /// <summary>The fully qualified directories on PATH, in order, without duplicates.</summary>
    public static IReadOnlyList<string> PathDirectories(ISystemProbe probe)
    {
        var os = probe.Os;
        return (probe.Environment("PATH") ?? "")
            .Split(ListSeparator(os), StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .Select(directory => directory.Trim('"'))
            .Where(directory => IsAbsolute(os, directory))
            .Distinct(Comparer(os))
            .ToArray();
    }

    /// <summary>Finds a program on PATH (Windows adds <c>.exe</c> when the name has no extension).</summary>
    public static string? FindOnPath(ISystemProbe probe, string name)
    {
        var os = probe.Os;
        if (IsAbsolute(os, name))
            return probe.FileExists(name) ? name : null;
        var file = os == OsFamily.Windows && !Path.HasExtension(name) ? name + ".exe" : name;
        foreach (var directory in PathDirectories(probe))
        {
            var candidate = Join(os, directory, file);
            if (probe.FileExists(candidate))
                return candidate;
        }
        return null;
    }
}

/// <summary>The probe for the machine this process runs on.</summary>
public sealed class SystemProbe : ISystemProbe
{
    public static SystemProbe Instance { get; } = new();

    public OsFamily Os => OsInfo.Current;

    public bool FileExists(string path)
    {
        try { return File.Exists(path); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException) { return false; }
    }

    public bool DirectoryExists(string path)
    {
        try { return Directory.Exists(path); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException) { return false; }
    }

    public IEnumerable<string> Directories(string path, string pattern)
    {
        try { return Directory.Exists(path) ? Directory.EnumerateDirectories(path, pattern).ToArray() : []; }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException) { return []; }
    }

    public string? Environment(string name) => System.Environment.GetEnvironmentVariable(name);

    public string RealPath(string path)
    {
        try { return Resolve(Path.GetFullPath(path), 0); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return path;
        }

        // Component by component, so a linked folder (/bin -> usr/bin) resolves as well as a linked file.
        static string Resolve(string full, int depth)
        {
            if (depth > 32)
                return full;
            var root = Path.GetPathRoot(full) ?? "";
            var current = root;
            foreach (var part in full[root.Length..].Split([Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar],
                         StringSplitOptions.RemoveEmptyEntries))
            {
                var next = Path.Combine(current, part);
                FileSystemInfo info = Directory.Exists(next) ? new DirectoryInfo(next) : new FileInfo(next);
                if (info.LinkTarget is { } target)
                    next = Resolve(Path.GetFullPath(Path.Combine(current, target)), depth + 1);
                current = next;
            }
            return current;
        }
    }

    public string Folder(KnownFolder folder) => folder switch
    {
        KnownFolder.Home => System.Environment.GetFolderPath(System.Environment.SpecialFolder.UserProfile),
        KnownFolder.LocalAppData => System.Environment.GetFolderPath(System.Environment.SpecialFolder.LocalApplicationData),
        KnownFolder.ProgramFiles => System.Environment.GetFolderPath(System.Environment.SpecialFolder.ProgramFiles),
        KnownFolder.ProgramFilesX86 => System.Environment.GetFolderPath(System.Environment.SpecialFolder.ProgramFilesX86),
        KnownFolder.System => System.Environment.GetFolderPath(System.Environment.SpecialFolder.System),
        KnownFolder.Windows => System.Environment.GetFolderPath(System.Environment.SpecialFolder.Windows),
        _ => ""
    };

    public IReadOnlyList<string> NamedPipes()
    {
        if (!OperatingSystem.IsWindows())
            return [];
        try { return Directory.GetFiles(@"\\.\pipe\").Select(pipe => pipe[@"\\.\pipe\".Length..]).ToArray(); }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException) { return []; }
    }
}
