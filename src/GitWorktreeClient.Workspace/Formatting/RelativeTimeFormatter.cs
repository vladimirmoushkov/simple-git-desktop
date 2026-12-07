using System.Globalization;

namespace GitWorktreeClient.Workspace.Formatting;

/// <summary>
/// Relative dates for rows ("3 months ago") and the absolute local date for their tooltips. The buckets match
/// <c>CommitItem.Relative</c>: under a minute, minutes, hours, days (under 30), months of 30 days, years of 365.
/// </summary>
public static class RelativeTimeFormatter
{
    public static string Relative(DateTimeOffset value, DateTimeOffset now) => Relative(now - value);

    public static string Relative(TimeSpan age)
    {
        if (age < TimeSpan.Zero)
            age = TimeSpan.Zero;
        if (age.TotalMinutes < 1) return "just now";
        if (age.TotalHours < 1) return Plural((int)age.TotalMinutes, "minute");
        if (age.TotalDays < 1) return Plural((int)age.TotalHours, "hour");
        if (age.TotalDays < 30) return Plural((int)age.TotalDays, "day");
        if (age.TotalDays < 365) return Plural((int)(age.TotalDays / 30), "month");
        return Plural((int)(age.TotalDays / 365), "year");

        static string Plural(int value, string unit) => $"{value} {unit}{(value == 1 ? "" : "s")} ago";
    }

    /// <summary>
    /// The compact form for captions where space is short (the sync button's commits card): "just now", "12 min",
    /// "3 h", "5 d", "4 mo", "2 y", with the same buckets as <see cref="Relative(TimeSpan)"/>.
    /// </summary>
    public static string Short(TimeSpan age)
    {
        if (age < TimeSpan.Zero)
            age = TimeSpan.Zero;
        if (age.TotalMinutes < 1) return "just now";
        if (age.TotalHours < 1) return $"{(int)age.TotalMinutes} min";
        if (age.TotalDays < 1) return $"{(int)age.TotalHours} h";
        if (age.TotalDays < 30) return $"{(int)age.TotalDays} d";
        if (age.TotalDays < 365) return $"{(int)(age.TotalDays / 30)} mo";
        return $"{(int)(age.TotalDays / 365)} y";
    }

    /// <summary>Long local date and short time in <paramref name="culture"/>, e.g. "Saturday, 5 December 2026 13:15".</summary>
    public static string Absolute(DateTimeOffset value, CultureInfo culture) =>
        value.ToLocalTime().ToString("f", culture);

    /// <summary>How long until <see cref="Relative(TimeSpan)"/> can change for this age (for refresh scheduling).</summary>
    public static TimeSpan NextChange(TimeSpan age)
    {
        if (age < TimeSpan.Zero)
            return -age;
        if (age.TotalHours < 1)
            return TimeSpan.FromMinutes(1) - TimeSpan.FromTicks(age.Ticks % TimeSpan.TicksPerMinute);
        if (age.TotalDays < 1)
            return TimeSpan.FromHours(1) - TimeSpan.FromTicks(age.Ticks % TimeSpan.TicksPerHour);
        return TimeSpan.FromDays(1) - TimeSpan.FromTicks(age.Ticks % TimeSpan.TicksPerDay);
    }
}
