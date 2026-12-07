using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Shell;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>The Commit button names the branch the commit goes to.</summary>
public sealed class CommitLabelTests
{
    private static ComposerViewModel Open(HeaderHarness harness, string path)
    {
        harness.Open(path);
        return harness.Shell.Composer;
    }

    [Fact]
    public void The_button_names_the_branch_and_its_tooltip_and_name_count_the_files()
    {
        using var harness = new HeaderHarness();
        var repo = GitSandbox.Init("label");
        GitSandbox.Run(repo, "checkout", "--quiet", "-b", "feature/x");
        File.WriteAllText(Path.Combine(repo, "one.txt"), "1\n");
        File.WriteAllText(Path.Combine(repo, "two.txt"), "2\n");
        GitSandbox.Run(repo, "add", "one.txt", "two.txt");
        var composer = Open(harness, repo);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Changes.Staged.Count == 2));
        Assert.Equal("Commit to feature/x", composer.CommitText);
        Assert.Equal("Co_mmit to", composer.CommitAccessPrefix);
        Assert.Equal("feature/x", composer.CommitBranchText);
        Assert.Equal("Commit 2 files to feature/x", composer.CommitAccessibleName);
        Assert.Equal("Commit 2 files", composer.CommitFilesText);

        var commit = harness.Shell.Commands[ChangesCommands.Commit];
        composer.Message = "Add two files";
        Assert.True(harness.Ui.RunUntil(() => commit.IsEnabled), composer.CommitBlockedReason);
        Assert.Equal($"Commit 2 staged files to feature/x ({commit.GestureText})", commit.Tooltip);
        if (OperatingSystem.IsWindows() || OperatingSystem.IsLinux())
            Assert.Equal("Commit 2 staged files to feature/x (Ctrl+Enter)", commit.Tooltip);
        // Disabled: the tooltip says why, the rule is unchanged.
        composer.Message = "";
        Assert.Equal("Write a commit message", commit.Tooltip);

        composer.IsCommitting = true;
        Assert.Equal("Committing…", composer.CommitText);
        Assert.Equal("Co_mmitting…", composer.CommitAccessPrefix);
        Assert.False(composer.HasCommitBranchText);
        composer.IsCommitting = false;
    }

    [Fact]
    public void A_detached_head_and_an_unborn_branch()
    {
        using var harness = new HeaderHarness();
        var repo = GitSandbox.Init("detached");
        GitSandbox.Run(repo, "checkout", "--quiet", "--detach");
        File.WriteAllText(Path.Combine(repo, "one.txt"), "1\n");
        GitSandbox.Run(repo, "add", "one.txt");
        var composer = Open(harness, repo);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Changes.Staged.Count == 1));
        Assert.Equal("Commit (detached HEAD)", composer.CommitText);
        Assert.Equal("Co_mmit (detached HEAD)", composer.CommitAccessPrefix);
        Assert.False(composer.HasCommitBranchText);
        Assert.Equal("Commit 1 file (detached HEAD)", composer.CommitAccessibleName);
        Assert.Equal("Commit 1 staged file (detached HEAD)", composer.CommitDescription);

        var unborn = GitSandbox.Init("unborn", commit: false);
        File.WriteAllText(Path.Combine(unborn, "first.txt"), "1\n");
        GitSandbox.Run(unborn, "add", "first.txt");
        composer = Open(harness, unborn);
        Assert.True(harness.Ui.RunUntil(() => harness.Shell.Changes.Staged.Count == 1));
        Assert.Equal("Commit to main", composer.CommitText);
        Assert.Equal("Commit 1 file to main", composer.CommitAccessibleName);
    }
}
