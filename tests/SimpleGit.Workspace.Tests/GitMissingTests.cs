using SimpleGit.Core;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Tests;

/// <summary>A machine without Git: the workspace says so, and finds a Git installed while the app runs.</summary>
public sealed class GitMissingTests
{
    private sealed class SwitchableDiscovery : IGitDiscovery
    {
        public string? Path { get; set; }
        public string? FindGit() => Path;
        public IReadOnlyList<string> Candidates() => Path is { } path ? [path] : [];
    }

    [Fact]
    public void No_git_marks_the_workspace_and_another_look_finds_a_git_installed_meanwhile()
    {
        var file = Path.Combine(Path.GetTempPath(), $"simplegit-gitmissing-{Guid.NewGuid():N}.json");
        try
        {
            var ui = new PumpedDispatcher();
            var settings = new SettingsStore(new SettingsLocation(file));
            settings.Load();
            var discovery = new SwitchableDiscovery();
            using var controller = new WorkspaceController(ui, discovery, new OperationTracker(ui), settings);

            controller.Prepare();
            Assert.True(ui.Pump(() => controller.GitMissing, 10_000));

            // Prepare looks again only because the last look found nothing (Welcome's Check again, or the next action).
            discovery.Path = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for this test.");
            controller.Prepare();
            Assert.True(ui.Pump(() => !controller.GitMissing, 10_000));
            discovery.Path = null;
            controller.Prepare();
            ui.Drain(200);
            Assert.False(controller.GitMissing); // a Git that was found is kept
        }
        finally
        {
            File.Delete(file);
        }
    }

    [Fact]
    public void The_messages_name_the_git_to_install_and_where_to_get_it()
    {
        Assert.Equal("https://git-scm.com/downloads/win", GitRequirement.DownloadPage(OsFamily.Windows).AbsoluteUri);
        Assert.Equal("https://git-scm.com/downloads/mac", GitRequirement.DownloadPage(OsFamily.MacOS).AbsoluteUri);
        Assert.Equal("https://git-scm.com/downloads/linux", GitRequirement.DownloadPage(OsFamily.Linux).AbsoluteUri);
        Assert.Contains("Git for Windows 2.36 or later", GitRequirement.NotFound(OsFamily.Windows), StringComparison.Ordinal);
        Assert.Contains("git-scm.com", GitRequirement.NotFound(OsFamily.Linux), StringComparison.Ordinal);
        Assert.Contains("Check again", GitRequirement.Notice(OsFamily.MacOS), StringComparison.Ordinal);
        Assert.DoesNotContain("Git for Windows", GitRequirement.Notice(OsFamily.Linux), StringComparison.Ordinal);
    }
}
