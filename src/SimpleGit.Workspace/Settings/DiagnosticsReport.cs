using System.Globalization;
using System.Runtime.InteropServices;
using System.Text;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Workspace.Settings;

/// <summary>
/// Facts about the open repository for a bug report: counts and switches, never names, paths, remote URLs, branches or
/// identities. A null value was not known cheaply.
/// </summary>
public sealed record RepositoryDiagnostics(bool Bare, int? Worktrees, int? Submodules, int? Remotes, string? FileMonitor,
    string? UntrackedCache, string? Operation);

/// <summary>What "Copy diagnostics" reports. Paths are hidden by <see cref="DiagnosticsReport.Format"/>, not here.</summary>
public sealed record DiagnosticsFacts(
    string AppVersion,
    string Edition,
    string OperatingSystem,
    string Runtime,
    string ProcessArchitecture,
    string OsArchitecture,
    string? GitVersion,
    string? GitPath,
    bool GitChosenInSettings,
    double UiScale,
    ThemePreference Theme,
    bool IsDark,
    bool RepositoryOpen,
    RepositoryDiagnostics? Repository);

/// <summary>
/// "Copy diagnostics": plain text for a bug report. The user's home folder in a path becomes <c>~</c>, and a folder named
/// like the user elsewhere becomes <c>&lt;user&gt;</c>; repository paths, remote URLs, branch names, identities and
/// emails are never part of the facts.
/// </summary>
public static class DiagnosticsReport
{
    /// <summary>The text: one fact per line, the repository's indented under "Repository".</summary>
    public static string Format(DiagnosticsFacts facts, string? home, string? userName)
    {
        var text = new StringBuilder();
        void Line(string label, string? value, int indent = 0) =>
            text.Append(' ', indent).Append(label).Append(": ").Append(value ?? "unknown").Append('\n');

        text.Append("Simple Git Desktop ").Append(facts.AppVersion).Append('\n');
        Line("Edition", facts.Edition);
        Line("OS", facts.OperatingSystem);
        Line("Runtime", facts.Runtime);
        Line("Architecture", facts.ProcessArchitecture == facts.OsArchitecture
            ? facts.ProcessArchitecture : $"{facts.ProcessArchitecture} (OS {facts.OsArchitecture})");
        Line("Git", facts.GitVersion ?? (facts.GitPath == null ? "not found" : null));
        if (facts.GitPath != null)
            Line("Git path", $"{HidePersonal(facts.GitPath, home, userName)} ({(facts.GitChosenInSettings ? "chosen in Settings" : "found automatically")})");
        Line("UI scale", $"{Math.Round(facts.UiScale * 100).ToString(CultureInfo.InvariantCulture)} %");
        Line("Theme", $"{(facts.IsDark ? "dark" : "light")} ({facts.Theme switch
        {
            ThemePreference.Light => "Light chosen",
            ThemePreference.Dark => "Dark chosen",
            _ => "follows the system"
        }})");
        if (!facts.RepositoryOpen)
            Line("Repository", "none open");
        else
        {
            Line("Repository", facts.Repository is { Bare: true } ? "open (bare)" : "open");
            if (facts.Repository is { } repository)
            {
                Line("Worktrees", Count(repository.Worktrees), 2);
                Line("Submodules (initialized)", Count(repository.Submodules), 2);
                Line("Remotes", Count(repository.Remotes), 2);
                if (!repository.Bare)
                {
                    Line("core.fsmonitor", repository.FileMonitor, 2);
                    Line("core.untrackedCache", repository.UntrackedCache, 2);
                }
                if (repository.Operation is { Length: > 0 } operation)
                    Line("In progress", operation, 2);
            }
        }
        return Scrub(text.ToString(), home, userName);
    }

    private static string? Count(int? count) => count?.ToString(CultureInfo.InvariantCulture);

    /// <summary>
    /// <paramref name="path"/> with the home folder as <c>~</c> and any folder named <paramref name="userName"/> as
    /// <c>&lt;user&gt;</c>, as is a folder named like the home folder (letter case ignored except on Linux).
    /// </summary>
    public static string HidePersonal(string path, string? home, string? userName) => Scrub(path, home, userName);

    private static string Scrub(string text, string? home, string? userName)
    {
        var comparison = OsInfo.Current == OsFamily.Linux ? StringComparison.Ordinal : StringComparison.OrdinalIgnoreCase;
        if (Path.TrimEndingDirectorySeparator(home ?? "") is { Length: > 1 } root)
        {
            // Both separators: Git and settings may write either on Windows.
            foreach (var variant in new[] { root, root.Replace('\\', '/'), root.Replace('/', '\\') }.Distinct(StringComparer.Ordinal))
                text = ReplaceFolder(text, variant, "~", comparison);
        }
        // The user name, and the home folder's own name (they can differ), as whole folder names anywhere else.
        foreach (var name in new[] { userName, Path.GetFileName(Path.TrimEndingDirectorySeparator(home ?? "")) }
                     .Where(name => name is { Length: > 0 }).Distinct(StringComparer.OrdinalIgnoreCase).OrderByDescending(name => name!.Length))
            text = ReplaceSegment(text, name!, "<user>", comparison);
        return text;
    }

    /// <summary>Replaces <paramref name="folder"/> where it is a whole folder: followed by a separator, a line end, a quote or nothing.</summary>
    private static string ReplaceFolder(string text, string folder, string replacement, StringComparison comparison)
    {
        var result = new StringBuilder();
        var index = 0;
        while (index < text.Length)
        {
            var found = text.IndexOf(folder, index, comparison);
            if (found < 0)
                break;
            var end = found + folder.Length;
            if (end < text.Length && text[end] is not ('\\' or '/' or '\n' or '\r' or '"' or '\''))
            {
                result.Append(text, index, end - index);
                index = end;
                continue;
            }
            result.Append(text, index, found - index).Append(replacement);
            index = end;
        }
        return result.Append(text, index, text.Length - index).ToString();
    }

    /// <summary>Replaces <paramref name="name"/> where it is a whole path segment (between separators or the text's ends).</summary>
    private static string ReplaceSegment(string text, string name, string replacement, StringComparison comparison)
    {
        var result = new StringBuilder();
        var index = 0;
        while (index < text.Length)
        {
            var found = text.IndexOf(name, index, comparison);
            if (found < 0)
                break;
            var end = found + name.Length;
            var before = found == 0 ? ' ' : text[found - 1];
            // The end of the text ends a folder name too.
            var after = end >= text.Length ? '/' : text[end];
            if (before is '\\' or '/' && IsBoundary(after))
            {
                result.Append(text, index, found - index).Append(replacement);
                index = end;
                continue;
            }
            result.Append(text, index, found + 1 - index);
            index = found + 1;
        }
        return result.Append(text, index, text.Length - index).ToString();
    }

    /// <summary>What may follow a whole folder name: a separator, a line end or a quote (not a space: names have spaces).</summary>
    private static bool IsBoundary(char next) => next is '\\' or '/' or '\n' or '\r' or '"' or '\'';

    // ------------------------------------------------------------------ facts about this process and system

    /// <summary>
    /// The edition: the Microsoft Store package, the Windows MSI or zip, macOS, Linux; "development build" when the
    /// executable has the development name (<c>SimpleGit.Desktop</c>; packages name it <c>SimpleGitDesktop</c>).
    /// </summary>
    public static string Edition(OsFamily os, bool packaged, string? processName)
    {
        var edition = os switch
        {
            OsFamily.Windows => packaged ? "Microsoft Store package" : "Windows MSI or zip",
            OsFamily.MacOS => "macOS",
            _ => "Linux"
        };
        return string.Equals(processName, "SimpleGit.Desktop", StringComparison.OrdinalIgnoreCase) ? $"{edition}, development build" : edition;
    }

    /// <summary>This executable's name without its extension (<c>SimpleGitDesktop</c> in packages), or null.</summary>
    public static string? ProcessName()
    {
        try { return Path.GetFileNameWithoutExtension(Environment.ProcessPath); }
        catch (ArgumentException) { return null; }
    }

    /// <summary>"Windows 11 (10.0.26100)", "macOS 15.2.0", "Ubuntu 24.04.1 LTS (Linux 6.8.0)".</summary>
    public static string OperatingSystemName()
    {
        var version = Environment.OSVersion.Version;
        if (OperatingSystem.IsWindows())
            return $"Windows {(version.Build >= 22000 ? "11" : "10")} ({version})";
        if (OperatingSystem.IsMacOS())
            return $"macOS {version}";
        var name = LinuxPrettyName();
        return name == null ? $"Linux {version}" : $"{name} (Linux {version})";
    }

    /// <summary>PRETTY_NAME from /etc/os-release ("Ubuntu 24.04.1 LTS"), or null.</summary>
    private static string? LinuxPrettyName()
    {
        try
        {
            foreach (var line in File.ReadLines("/etc/os-release"))
                if (line.StartsWith("PRETTY_NAME=", StringComparison.Ordinal))
                    return line["PRETTY_NAME=".Length..].Trim().Trim('"') is { Length: > 0 and < 100 } name ? name : null;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
        }
        return null;
    }

    /// <summary>The facts of this process that need no reads: version, edition, OS, runtime and architecture.</summary>
    internal static (string Version, string Edition, string Os, string Runtime, string Process, string OsArchitecture) Process(bool packaged)
    {
        return (ReleaseVersion.Running?.ToString() ?? "unknown", Edition(OsInfo.Current, packaged, ProcessName()), OperatingSystemName(),
            RuntimeInformation.FrameworkDescription, RuntimeInformation.ProcessArchitecture.ToString().ToLowerInvariant(),
            RuntimeInformation.OSArchitecture.ToString().ToLowerInvariant());
    }
}
