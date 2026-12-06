namespace GitWorktreeClient.Workspace.Tests;

/// <summary>The Linux package README names fonts with CJK and emoji coverage (the app bundles Inter only; QA Linux obs).</summary>
public sealed class PackagingReadmeTests
{
    [Fact]
    public void The_linux_readme_names_cjk_and_emoji_fonts_for_each_tested_family()
    {
        var root = AppContext.BaseDirectory;
        while (root != null && !File.Exists(Path.Combine(root, "GitWorktreeClient.sln")))
            root = Path.GetDirectoryName(root);
        Assert.NotNull(root);
        var readme = File.ReadAllText(Path.Combine(root, "packaging", "linux", "README.txt"));
        foreach (var package in new[] { "fonts-noto-cjk", "fonts-noto-color-emoji", "google-noto-sans-cjk-fonts", "google-noto-color-emoji-fonts" })
            Assert.Contains(package, readme, StringComparison.Ordinal);
    }
}
