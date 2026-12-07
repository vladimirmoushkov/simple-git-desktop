using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Dialogs;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Header;

/// <summary>
/// "Switch to feature/x with uncommitted changes?": stash them so the branch starts clean (the default), or bring them
/// along when they do not conflict. Cancel keeps everything as it is.
/// </summary>
public sealed class SwitchWithChangesDialog : ConfirmationDialog
{
    public SwitchWithChangesDialog(string target, string current, int changedFiles)
        : base($"Switch to {target} with uncommitted changes?",
            $"{(changedFiles == 1 ? "1 changed file" : $"{changedFiles:N0} changed files")} on {current}. " +
            $"Stash them so {target} starts clean, or bring them along if they don't conflict.",
            null, "Stash and switch", destructive: false)
    {
        Branch = target;
        SecondaryText = "Bring changes";
        Width = 480;
    }

    /// <summary>The branch to switch to.</summary>
    public string Branch { get; }

    /// <summary>The user chose "Bring changes" (a plain switch).</summary>
    public bool BringChanges => ChoseSecondary;
}

// Switching branches with uncommitted changes (stash and switch, or bring the changes along).
public sealed partial class HeaderActions
{
    /// <summary>The message of the stash "Stash and switch" makes.</summary>
    public static string StashMessageBeforeSwitch(string target) => $"Before switching to {target}";

    private async Task SwitchWithChangesAsync(WorkspaceSession session, string target)
    {
        _title.CloseFlyouts();
        var current = session.Status.Branch ?? "a detached HEAD";
        var dialog = new SwitchWithChangesDialog(target, current, session.Status.Changes.Count);
        if (!await _dialogs.ShowAsync(dialog).ConfigureAwait(true) || !CanStillWrite(session))
            return;
        if (dialog.BringChanges)
            await BringChangesAsync(Session ?? session, target, current).ConfigureAwait(true);
        else
            await StashAndSwitchAsync(Session ?? session, target).ConfigureAwait(true);
    }

    /// <summary>
    /// <c>git stash push --include-untracked -m "Before switching to …"</c>, then the switch, as one write. When the switch
    /// fails the error says so and that the changes are safe in the stash.
    /// </summary>
    private async Task StashAndSwitchAsync(WorkspaceSession session, string target)
    {
        var message = StashMessageBeforeSwitch(target);
        var stashed = false;
        var switched = await RunWriteAsync($"Stashing changes before switching to {target}…", async operation =>
        {
            var pushed = await Task.Run(() => session.Git.StashAsync(session.Location, message, includeUntracked: true)).ConfigureAwait(true);
            stashed = pushed.Created;
            operation.Report($"Switching to {target}…");
            try
            {
                await WithProgress(operation, $"Switching to {target}",
                    progress => session.Git.SwitchAsync(session.Location, target, progress, operation.Token)).ConfigureAwait(true);
            }
            catch (GitException ex) when (stashed)
            {
                // The explanation first, Git's output after a blank line: the status row shows the first paragraph.
                throw new GitException($"Git did not switch to {target}. Your changes are safe in the stash “{message}”.\n\n{ex.Message}",
                    ex.ExitCode);
            }
        }, null, OperationOptions.UncancellableWrite).ConfigureAwait(true);
        if (switched)
            _operations.ShowNotice(stashed ? $"Switched to {target} · changes stashed" : $"Switched to {target}");
    }

    /// <summary>
    /// A plain switch that carries the changes. When Git refuses because files would be overwritten, its message is shown
    /// with the offer to stash them and switch.
    /// </summary>
    private async Task BringChangesAsync(WorkspaceSession session, string target, string current)
    {
        GitException? refused = null;
        var ok = await RunWriteAsync($"Switching to {target}…", async operation =>
        {
            try
            {
                await WithProgress(operation, $"Switching to {target}",
                    progress => session.Git.SwitchAsync(session.Location, target, progress, operation.Token)).ConfigureAwait(true);
            }
            catch (GitException ex) when (WouldBeOverwritten(ex.Message))
            {
                refused = ex;
            }
        }, null, OperationOptions.UncancellableWrite).ConfigureAwait(true);
        if (!ok)
            return;
        if (refused == null)
        {
            _operations.ShowNotice($"Switched to {target}");
            return;
        }
        var files = OverwrittenFiles(refused.Message);
        var offer = new ConfirmationDialog($"Git did not switch to {target}",
            $"{(files.Count == 1 ? "This file has" : "These files have")} changes that {target} would overwrite. " +
            $"Stash the changes so {target} starts clean, or cancel and keep working on {current}.",
            files.Count > 0 ? string.Join("\n", files) : refused.Message.Trim(), "Stash and switch", destructive: false);
        if (!await _dialogs.ShowAsync(offer).ConfigureAwait(true) || Session is not { } now || !CanStillWrite(now))
            return;
        await StashAndSwitchAsync(now, target).ConfigureAwait(true);
    }

    /// <summary>Git refused to switch because local changes or untracked files would be overwritten.</summary>
    internal static bool WouldBeOverwritten(string message) =>
        message.Contains("would be overwritten by checkout", StringComparison.OrdinalIgnoreCase) ||
        message.Contains("would be overwritten by switch", StringComparison.OrdinalIgnoreCase);

    /// <summary>The paths Git lists (tab-indented) under "would be overwritten".</summary>
    internal static IReadOnlyList<string> OverwrittenFiles(string message) =>
        message.ReplaceLineEndings("\n").Split('\n')
            .Where(line => line.StartsWith('\t') && line.Trim().Length > 0)
            .Select(line => line.Trim()).Distinct(StringComparer.Ordinal).ToArray();
}
