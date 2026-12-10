namespace SimpleGit.Tests;

/// <summary>
/// The scale fixtures `simplegit-bench fixture` generates (tools/README.md, "Fixtures"): `artifacts/fixtures/&lt;tier&gt;` in this
/// checkout, ignored by Git, or under SIMPLE_GIT_DESKTOP_SCALE_FIXTURES (a worktree of this repository can point there). They
/// are only read. Tests that need a tier skip when it is not there, as on CI.
/// </summary>
internal static class ScaleFixtures
{
    public static string Root { get; } = Environment.GetEnvironmentVariable("SIMPLE_GIT_DESKTOP_SCALE_FIXTURES") is { Length: > 0 } root
        ? root
        : Path.Combine(CheckoutRoot(), "artifacts", "fixtures");

    /// <summary>The main checkout of a tier, `medium` or `large`.</summary>
    public static string Repository(string tier) => Path.Combine(Root, tier, "repo");

    private static string CheckoutRoot()
    {
        for (var directory = new DirectoryInfo(AppContext.BaseDirectory); directory != null; directory = directory.Parent)
            if (File.Exists(Path.Combine(directory.FullName, "SimpleGit.sln")))
                return directory.FullName;
        return AppContext.BaseDirectory;
    }
}
