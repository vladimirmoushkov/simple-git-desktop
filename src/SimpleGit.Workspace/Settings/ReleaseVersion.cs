using System.Reflection;

namespace SimpleGit.Workspace.Settings;

/// <summary>
/// A semantic version (<c>MAJOR.MINOR.PATCH</c>, an optional <c>-pre.release</c>, build metadata after <c>+</c> ignored),
/// as release tags (<c>v0.35.0</c>) and the app's own version are written. Ordered as Semantic Versioning 2.0 orders
/// them: a pre-release comes before its release.
/// </summary>
public sealed record ReleaseVersion(int Major, int Minor, int Patch, string? PreRelease = null) : IComparable<ReleaseVersion>
{
    public bool IsPreRelease => PreRelease != null;

    /// <summary>
    /// Parses <c>0.35.0</c>, <c>v0.35.0</c>, <c>0.35.0-beta.1</c> and <c>0.35.0+4e5c8b6</c>; null for anything else
    /// (two or four parts, letters in a number, an empty pre-release part, leading zeros).
    /// </summary>
    public static ReleaseVersion? Parse(string? text)
    {
        if (string.IsNullOrWhiteSpace(text))
            return null;
        var value = text.Trim();
        if (value[0] is 'v' or 'V')
            value = value[1..];
        if (value.IndexOf('+') is var plus and >= 0)
        {
            if (!Identifiers(value[(plus + 1)..], numericRules: false))
                return null;
            value = value[..plus];
        }
        string? pre = null;
        if (value.IndexOf('-') is var dash and >= 0)
        {
            pre = value[(dash + 1)..];
            if (!Identifiers(pre, numericRules: true))
                return null;
            value = value[..dash];
        }
        var parts = value.Split('.');
        if (parts.Length != 3 || !Number(parts[0], out var major) || !Number(parts[1], out var minor) || !Number(parts[2], out var patch))
            return null;
        return new ReleaseVersion(major, minor, patch, pre);
    }

    /// <summary>The version this process runs: the entry assembly's informational version (the project's <c>Version</c>).</summary>
    public static ReleaseVersion? Running { get; } = Parse(Assembly.GetEntryAssembly()
        ?.GetCustomAttribute<AssemblyInformationalVersionAttribute>()?.InformationalVersion);

    public int CompareTo(ReleaseVersion? other)
    {
        if (other is null)
            return 1;
        var core = (Major, Minor, Patch).CompareTo((other.Major, other.Minor, other.Patch));
        if (core != 0)
            return core;
        if (PreRelease == null || other.PreRelease == null)
            return PreRelease == null ? other.PreRelease == null ? 0 : 1 : -1;
        var left = PreRelease.Split('.');
        var right = other.PreRelease.Split('.');
        for (var index = 0; index < Math.Min(left.Length, right.Length); index++)
        {
            var leftNumeric = long.TryParse(left[index], out var leftNumber) && left[index].All(char.IsAsciiDigit);
            var rightNumeric = long.TryParse(right[index], out var rightNumber) && right[index].All(char.IsAsciiDigit);
            var order = (leftNumeric, rightNumeric) switch
            {
                (true, true) => leftNumber.CompareTo(rightNumber),
                (true, false) => -1,
                (false, true) => 1,
                _ => string.CompareOrdinal(left[index], right[index])
            };
            if (order != 0)
                return Math.Sign(order);
        }
        return left.Length.CompareTo(right.Length);
    }

    public static bool operator >(ReleaseVersion? left, ReleaseVersion? right) => left is not null && left.CompareTo(right) > 0;
    public static bool operator <(ReleaseVersion? left, ReleaseVersion? right) => right is not null && right.CompareTo(left) > 0;
    public static bool operator >=(ReleaseVersion? left, ReleaseVersion? right) => !(left < right);
    public static bool operator <=(ReleaseVersion? left, ReleaseVersion? right) => !(left > right);

    /// <summary>"0.35.0" or "0.35.0-beta.1" (no "v", no build metadata).</summary>
    public override string ToString() => PreRelease == null ? $"{Major}.{Minor}.{Patch}" : $"{Major}.{Minor}.{Patch}-{PreRelease}";

    private static bool Number(string text, out int value)
    {
        value = 0;
        return text.Length > 0 && text.All(char.IsAsciiDigit) && (text.Length == 1 || text[0] != '0') &&
               int.TryParse(text, System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out value);
    }

    /// <summary>Dot-separated, non-empty identifiers of ASCII letters, digits and hyphens (numeric ones without leading zeros).</summary>
    private static bool Identifiers(string text, bool numericRules) => text.Length > 0 && text.Split('.').All(part =>
        part.Length > 0 && part.All(c => char.IsAsciiLetterOrDigit(c) || c == '-') &&
        (!numericRules || !part.All(char.IsAsciiDigit) || part.Length == 1 || part[0] != '0'));
}
