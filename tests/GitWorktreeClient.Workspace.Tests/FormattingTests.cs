using System.Globalization;
using GitWorktreeClient.Workspace.Formatting;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Tests;

public sealed class FormattingTests
{
    private static readonly DateTimeOffset Now = new(2026, 12, 5, 12, 0, 0, TimeSpan.Zero);

    [Theory]
    [InlineData(0, "just now")]
    [InlineData(59, "just now")]
    [InlineData(60, "1 minute ago")]
    [InlineData(5 * 60 + 30, "5 minutes ago")]
    [InlineData(3600, "1 hour ago")]
    [InlineData(23 * 3600, "23 hours ago")]
    [InlineData(86400, "1 day ago")]
    [InlineData(29 * 86400, "29 days ago")]
    [InlineData(30 * 86400, "1 month ago")]
    [InlineData(95 * 86400, "3 months ago")]
    [InlineData(364 * 86400, "12 months ago")]
    [InlineData(365 * 86400, "1 year ago")]
    [InlineData(3 * 365 * 86400, "3 years ago")]
    public void Relative_uses_the_commit_row_buckets(long seconds, string expected)
    {
        var value = Now - TimeSpan.FromSeconds(seconds);
        Assert.Equal(expected, RelativeTimeFormatter.Relative(value, Now));
        // Identical to the commit row's formatter, so Items.cs can switch to this one.
        Assert.Equal(CommitItem.Relative(Now - value), RelativeTimeFormatter.Relative(value, Now));
    }

    [Fact]
    public void Future_dates_read_as_just_now()
    {
        Assert.Equal("just now", RelativeTimeFormatter.Relative(Now.AddHours(2), Now));
    }

    [Fact]
    public void Absolute_is_the_long_local_date_in_the_culture()
    {
        var culture = CultureInfo.GetCultureInfo("en-US");
        var value = new DateTimeOffset(2026, 3, 14, 15, 9, 0, TimeSpan.Zero);
        Assert.Equal(value.ToLocalTime().ToString("f", culture), RelativeTimeFormatter.Absolute(value, culture));
        Assert.Contains("2026", RelativeTimeFormatter.Absolute(value, culture));
    }

    [Fact]
    public void Next_change_is_the_end_of_the_current_bucket()
    {
        Assert.Equal(TimeSpan.FromSeconds(20), RelativeTimeFormatter.NextChange(TimeSpan.FromSeconds(40)));
        Assert.Equal(TimeSpan.FromMinutes(30), RelativeTimeFormatter.NextChange(TimeSpan.FromMinutes(90)));
    }
}
