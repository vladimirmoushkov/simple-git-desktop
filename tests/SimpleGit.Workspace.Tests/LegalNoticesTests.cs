using SimpleGit.Workspace.Settings;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// The legal notices (GPL-3.0 section 5(d)): the About group's text, and the files every package carries.
/// </summary>
public sealed class LegalNoticesTests
{
    private static string Root()
    {
        var root = AppContext.BaseDirectory;
        while (root != null && !File.Exists(Path.Combine(root, "SimpleGit.sln")))
            root = Path.GetDirectoryName(root);
        Assert.NotNull(root);
        return root;
    }

    [Fact]
    public void The_about_group_has_the_copyright_the_license_without_a_warranty_and_where_to_read_it()
    {
        Assert.Equal("Copyright © 2026 Vladimir Moushkov", SettingsDialog.CopyrightText);
        Assert.Contains("GNU General Public License, version 3 or later", SettingsDialog.LicenseText, StringComparison.Ordinal);
        Assert.Contains("no warranty", SettingsDialog.LicenseText, StringComparison.Ordinal);
        Assert.Contains("licenses folder", SettingsDialog.LicenseWhereText, StringComparison.Ordinal);
        Assert.Contains($"github.com/{UpdateCheck.ProjectSlug}", SettingsDialog.LicenseWhereText, StringComparison.Ordinal);
    }

    [Fact]
    public void The_notice_file_names_the_same_holder_and_license_as_the_about_group()
    {
        var notice = File.ReadAllText(Path.Combine(Root(), "NOTICE"));
        Assert.Contains("Copyright 2026 Vladimir Moushkov", notice, StringComparison.Ordinal);
        Assert.Contains("GPL-3.0-or-later", notice, StringComparison.Ordinal);
        Assert.Contains("WITHOUT ANY\nWARRANTY", notice.Replace("\r\n", "\n"), StringComparison.Ordinal);
        var license = File.ReadAllText(Path.Combine(Root(), "LICENSE"));
        Assert.Contains("GNU GENERAL PUBLIC LICENSE", license, StringComparison.Ordinal);
        Assert.Contains("Version 3, 29 June 2007", license, StringComparison.Ordinal);
    }

    [Fact]
    public void The_csharp_packages_carry_the_license_the_notices_libgit2_and_both_font_licenses()
    {
        var csproj = File.ReadAllText(Path.Combine(Root(), "src", "SimpleGit.Desktop", "SimpleGit.Desktop.csproj"));
        foreach (var file in new[] { "../../LICENSE", "../../NOTICE", "../../THIRD-PARTY-NOTICES.md", "libgit2.license.txt", "JetBrainsMono-OFL.txt", "Inter-OFL.txt" })
            Assert.Contains(file, csproj, StringComparison.Ordinal);
        Assert.Contains("Link=\"licenses/", csproj, StringComparison.Ordinal);
        foreach (var font in new[] { "Inter-OFL.txt", "JetBrainsMono-OFL.txt" })
            Assert.True(File.Exists(Path.Combine(Root(), "src", "SimpleGit.Desktop", "Assets", "Fonts", font)), font);
    }

    [Fact]
    public void The_rust_editions_licence_bundle_is_committed_and_names_its_parts()
    {
        var path = Path.Combine(Root(), "licenses", "THIRD-PARTY-LICENSES.txt");
        Assert.True(File.Exists(path), "run `python tools/gpui/licences.py generate`");
        var text = File.ReadAllText(path);
        foreach (var part in new[] { "Part 1:", "Part 2:", "Part 3:", "libgit2-sys ", "Inter 3.019", "JetBrains Mono", "Lucide" })
            Assert.Contains(part, text, StringComparison.Ordinal);
    }
}
