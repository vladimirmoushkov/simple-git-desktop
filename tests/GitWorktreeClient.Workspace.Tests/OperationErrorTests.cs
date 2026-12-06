using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Operations;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>A failed command's headline is the error, not Git's first informational line (QA D6).</summary>
[Collection("HeaderGit")]
public sealed class OperationErrorTests
{
    [Fact]
    public void The_headline_is_the_first_fatal_line_else_the_first_error_line_else_the_first_line()
    {
        var worktree = OperationError.FromText("Preparing worktree (new branch 'qa-wt2')\nfatal: could not create leading directories of 'x': Invalid argument\n");
        Assert.Equal("fatal: could not create leading directories of 'x': Invalid argument", worktree.Summary);
        Assert.StartsWith("Preparing worktree", worktree.Details, StringComparison.Ordinal);

        Assert.Equal("error: failed to push some refs to 'origin'",
            OperationError.FromText("To origin\n ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs to 'origin'\nhint: Updates were rejected").Summary);
        Assert.Equal("fatal: second",
            OperationError.FromText("Cloning into 'x'...\r\nerror: first\r\nfatal: second\r\n").Summary);
        Assert.Equal("Choose a remote to publish this branch.", OperationError.FromText("Choose a remote to publish this branch.").Summary);
        Assert.Equal("The operation failed.", OperationError.FromText("  \n ").Summary);
        // The app's own explanation comes first, Git's output after a blank line: the explanation is the headline.
        Assert.Equal("origin/main moved after your last fetch. Fetch and try again.",
            OperationError.FromText("origin/main moved after your last fetch. Fetch and try again.\n\nTo origin\nerror: failed to push some refs").Summary);
    }

    [Fact]
    public async Task A_worktree_that_cannot_be_created_is_summarised_by_gits_fatal_line()
    {
        var main = GitSandbox.Init("bad-worktree");
        var blocker = Path.Combine(Path.GetDirectoryName(main)!, "blocker");
        await File.WriteAllTextAsync(blocker, "a file, not a folder", TestContext.Current.CancellationToken);
        var git = new GitRepository(TestGit.Executable);
        var location = await git.OpenAsync(main);

        var failure = await Assert.ThrowsAsync<GitException>(() =>
            git.AddWorktreeAsync(location, Path.Combine(blocker, "wt"), "qa-wt2", "HEAD", null, CancellationToken.None));

        var error = OperationError.From(failure);
        Assert.StartsWith("fatal:", error.Summary, StringComparison.Ordinal);
        Assert.Equal(error.Summary, failure.Message.Split('\n').Select(line => line.Trim()).First(line => line.StartsWith("fatal:", StringComparison.Ordinal)));
        Assert.Contains("Preparing worktree", error.Details, StringComparison.Ordinal);
    }
}
