using System.Text.Json;
using System.Text.Json.Serialization;
using SimpleGit.Core;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Workspace.Settings;

/// <summary>A registered repository, the same JSON shape as R32's <c>Recent</c> entries.</summary>
public sealed record RecentRepository(string CommonDirectory, string MainPath, string CheckoutPath, string? Alias = null)
{
    /// <summary>The alias if set, else the folder name of <see cref="MainPath"/>, else the full path (as R32).</summary>
    public string Caption => Alias is { Length: > 0 } ? Alias : Path.GetFileName(MainPath.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar))
        is { Length: > 0 } name ? name : MainPath;
}

/// <summary>Saved authentication for one remote of one repository (keyed by common directory and remote name).</summary>
public sealed record SavedRemoteAuthentication(string CommonDirectory, string Remote, GitAuthentication Authentication);

/// <summary>Main window bounds in device-independent pixels, and whether it was maximized.</summary>
public sealed record WindowPlacement(double X, double Y, double Width, double Height, bool Maximized);

/// <summary>
/// The settings file. The R32 fields keep R32's names and JSON shape (System.Text.Json defaults: PascalCase, enums as
/// numbers) so a file written by either client reads in the other. Theme, window placement and sidebar width are
/// additions; properties this version does not know are kept in <see cref="Extra"/> and written back unchanged.
/// </summary>
public sealed class AppSettings
{
    internal static readonly JsonSerializerOptions Json = new();

    public string? GitPath { get; set; }
    public string? EditorPath { get; set; }
    public string? DefaultAuthorName { get; set; }
    public string? DefaultAuthorEmail { get; set; }
    public List<GitIdentity> AuthorProfiles { get; set; } = [];
    public Dictionary<string, GitIdentity> AuthorByRepository { get; set; } = new(PathKeys.Comparer);
    public List<SavedRemoteAuthentication> RemoteAuthentications { get; set; } = [];
    public List<RecentRepository> Recent { get; set; } = [];

    /// <summary>
    /// Repositories (common directories) whose commit identity is "App default": they follow
    /// <see cref="DefaultAuthorName"/>/<see cref="DefaultAuthorEmail"/> as it changes instead of pinning a copy
    /// (inconsistency 16). R32 does not know this list and reads these repositories as Automatic.
    /// </summary>
    public List<string> FollowDefaultIdentity { get; set; } = [];

    [JsonConverter(typeof(ThemePreferenceConverter))]
    public ThemePreference Theme { get; set; }

    public WindowPlacement? Window { get; set; }
    public double? SidebarWidth { get; set; }

    /// <summary>The comparison layout last chosen: "Unified", "Split" or "Stacked" (history feature; null = Split).</summary>
    public string? ComparisonLayout { get; set; }

    /// <summary>
    /// The last answer to "Speed up Git for this repository" when a repository was added (the Clone checkbox, or Undo
    /// after a silent add). Null until one is given, which means yes.
    /// </summary>
    public bool? SpeedUpGit { get; set; }

    /// <summary>The one-time offer to speed up Git for the repositories already in the list was made (whatever the answer).</summary>
    public bool SpeedUpGitOffered { get; set; }

    /// <summary>
    /// Settings' "Check for updates": ask GitHub for the latest release at most once a day (<see cref="UpdateCheck"/>). On
    /// unless turned off; never used by the Microsoft Store edition, which the Store updates.
    /// </summary>
    public bool CheckForUpdates { get; set; } = true;

    /// <summary>When the update check last asked GitHub, whatever the answer: the next request waits 24 hours from it.</summary>
    public DateTimeOffset? LastUpdateCheck { get; set; }

    /// <summary>The release tag "Skip this version" was chosen for (<c>v0.35.0</c>): that release is not offered again.</summary>
    public string? SkippedUpdate { get; set; }

    /// <summary>Properties written by a later version; preserved on save.</summary>
    [JsonExtensionData]
    public Dictionary<string, JsonElement>? Extra { get; set; }

    /// <summary>A deep copy (through JSON).</summary>
    public AppSettings Clone() => Parse(Serialize())!;

    internal string Serialize() => JsonSerializer.Serialize(this, Json);

    /// <summary>Parses settings JSON; null when the root is not an object (for example the literal <c>null</c>).</summary>
    internal static AppSettings? Parse(string json)
    {
        var settings = JsonSerializer.Deserialize<AppSettings>(json, Json);
        settings?.Normalize();
        return settings;
    }

    /// <summary>Applies R32's read rules: null lists become empty, repository keys are normalised.</summary>
    internal void Normalize()
    {
        AuthorProfiles ??= [];
        RemoteAuthentications ??= [];
        Recent ??= [];
        FollowDefaultIdentity = (FollowDefaultIdentity ?? []).Where(path => !string.IsNullOrWhiteSpace(path))
            .Select(PathKeys.Normalize).Distinct(PathKeys.Comparer).ToList();
        var authors = new Dictionary<string, GitIdentity>(PathKeys.Comparer);
        foreach (var entry in AuthorByRepository ?? [])
            authors[PathKeys.Normalize(entry.Key)] = entry.Value;
        AuthorByRepository = authors;
    }
}

/// <summary>Repository path keys: platform separators, no trailing separator, case-insensitive except on Linux.</summary>
public static class PathKeys
{
    public static StringComparer Comparer { get; } = OsInfo.Current == OsFamily.Linux ? StringComparer.Ordinal : StringComparer.OrdinalIgnoreCase;

    public static StringComparison Comparison { get; } = OsInfo.Current == OsFamily.Linux ? StringComparison.Ordinal : StringComparison.OrdinalIgnoreCase;

    public static string Normalize(string path) =>
        Path.TrimEndingDirectorySeparator(path.Replace(Path.AltDirectorySeparatorChar, Path.DirectorySeparatorChar)
            .Replace('/', Path.DirectorySeparatorChar));

    public static bool Same(string? left, string? right) =>
        left != null && right != null && string.Equals(Normalize(left), Normalize(right), Comparison);
}

/// <summary>Writes the theme as "System", "Light" or "Dark"; anything missing or unknown reads as System.</summary>
internal sealed class ThemePreferenceConverter : JsonConverter<ThemePreference>
{
    public override ThemePreference Read(ref Utf8JsonReader reader, Type typeToConvert, JsonSerializerOptions options)
    {
        if (reader.TokenType == JsonTokenType.String &&
            Enum.TryParse<ThemePreference>(reader.GetString(), ignoreCase: true, out var value) &&
            Enum.IsDefined(value) && !int.TryParse(reader.GetString(), out _))
            return value;
        reader.Skip();
        return ThemePreference.System;
    }

    public override void Write(Utf8JsonWriter writer, ThemePreference value, JsonSerializerOptions options) =>
        writer.WriteStringValue(Enum.IsDefined(value) ? value.ToString() : nameof(ThemePreference.System));
}
