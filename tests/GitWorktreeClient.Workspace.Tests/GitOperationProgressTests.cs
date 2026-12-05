using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Tests;

/// <summary>How Core's progress reaches the status row (integration of Core's progress overloads with the tracker).</summary>
public sealed class GitOperationProgressTests
{
    private static GitProgress Phase(string phase, int? percent = null, bool canCancel = true, bool remote = false) =>
        new(phase, percent, null, null, canCancel, remote);

    [Fact]
    public void A_transfer_shows_Git_phases_then_Finishing_without_Cancel()
    {
        var time = new ManualTime();
        var tracker = new OperationTracker(InlineDispatcher.Instance, time);
        var operation = tracker.Start("Fetching…", OperationOptions.Write);
        using var progress = new GitOperationProgress(operation, "Fetching", time, mayPrompt: true);

        progress.Report(Phase(GitProgress.Connecting));
        Assert.Equal("Fetching…", operation.Text);                              // Connecting keeps the operation's text
        progress.Report(Phase("remote: Counting objects", remote: true));     // as Core reports it
        Assert.Equal("Fetching · Remote: counting objects", operation.Text);
        progress.Report(Phase("Receiving objects", 45));
        Assert.Equal("Fetching · Receiving objects", operation.Text);
        Assert.Equal(0.45, operation.Progress);
        Assert.True(operation.CanCancel);

        time.Advance(SignInWatch.Delay);                                           // data moves: no sign-in hint
        Assert.Equal("Fetching · Receiving objects", operation.Text);

        progress.Report(Phase("Resolving deltas", 10, canCancel: false));
        Assert.Equal(OperationState.Finishing, operation.State);
        Assert.False(operation.CanCancel);
        Assert.Equal("Finishing · Resolving deltas", operation.Text);
        progress.Report(Phase(GitProgress.Finishing, canCancel: false));
        Assert.Equal(GitOperationProgress.FinishingText, operation.Text);
        Assert.Null(operation.Progress);
    }

    [Fact]
    public void A_transfer_that_does_not_start_says_it_waits_for_sign_in()
    {
        var time = new ManualTime();
        var tracker = new OperationTracker(InlineDispatcher.Instance, time);
        var operation = tracker.Start("Pushing main…", OperationOptions.Write);
        var mirrored = new List<string>();
        using var progress = new GitOperationProgress(operation, "Pushing main", time, mayPrompt: true, mirrored.Add);
        progress.Report(Phase(GitProgress.Connecting));
        time.Advance(SignInWatch.Delay);
        Assert.Equal(SignInWatch.Text, operation.Text);
        Assert.Equal([SignInWatch.Text], mirrored);
        Assert.True(operation.CanCancel);                                          // Cancel stops the prompt's helper
        progress.Report(Phase("Writing objects", 100, canCancel: false));
        Assert.False(operation.CanCancel);
    }

    [Fact]
    public void A_local_write_keeps_its_text_and_adds_the_phase()
    {
        var time = new ManualTime();
        var tracker = new OperationTracker(InlineDispatcher.Instance, time);
        var operation = tracker.Start("Switching to main…", OperationOptions.UncancellableWrite);
        using var progress = new GitOperationProgress(operation, "Switching to main", time, mayPrompt: false);
        progress.Report(Phase(GitProgress.Finishing, canCancel: false));
        Assert.Equal("Switching to main…", operation.Text);
        Assert.Equal(OperationState.Finishing, operation.State);
        progress.Report(Phase("Updating files", 30, canCancel: false));
        Assert.Equal("Switching to main · Updating files", operation.Text);
        Assert.Equal(0.30, operation.Progress);
        time.Advance(SignInWatch.Delay);
        Assert.Equal("Switching to main · Updating files", operation.Text);   // no sign-in hint for local writes
    }

    [Fact]
    public void Waiting_for_another_write_is_said()
    {
        var time = new ManualTime();
        var tracker = new OperationTracker(InlineDispatcher.Instance, time);
        var operation = tracker.Start("Fetching…", OperationOptions.Write);
        using var progress = new GitOperationProgress(operation, "Fetching", time, mayPrompt: false);
        progress.Report(Phase(GitProgress.Waiting));
        Assert.Equal(GitOperationProgress.WaitingText, operation.Text);
        Assert.True(operation.CanCancel);
    }
}
