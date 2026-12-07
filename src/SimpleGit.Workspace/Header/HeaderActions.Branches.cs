using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Header;

// Branches: switch, new, merge into current, delete (PARITY §3).
public sealed partial class HeaderActions
{
    private void AttachBranches()
    {
        _commands[RepositoryCommands.SwitchBranch].SetHandler(parameter => SwitchAsync(Item<BranchItem>(parameter)),
            parameter => Ready && CanUseBranches && (parameter is not BranchItem item || !item.IsCurrent), _ => BranchesBlocked());
        _commands[RepositoryCommands.NewBranch].SetHandler(_ => NewBranchAsync(), _ => Ready && CanUseBranches, _ => BranchesBlocked());
        _commands[RepositoryCommands.MergeBranch].SetHandler(parameter => MergeAsync(Item<BranchItem>(parameter)),
            parameter => CanEditHistory && (parameter is not BranchItem item || !item.IsCurrent),
            _ => BranchesBlocked() ?? (Session?.Status.Branch == null ? "Switch to a branch to merge into it" : null));
        _commands[RepositoryCommands.DeleteBranch].SetHandler(parameter => DeleteBranchAsync(Item<BranchItem>(parameter)),
            parameter => Ready && CanUseBranches && (parameter is not BranchItem item || !item.IsCurrent && item.Branch.WorktreePath == null),
            _ => BranchesBlocked());
    }

    /// <summary>R32: the branch picker is for a checkout with a working tree and no merge, rebase or other operation.</summary>
    private bool CanUseBranches => Session is { Location.IsBare: false, Status.Operation: null };

    /// <summary>R32 <c>CanEditHistory</c>: ready, a working checkout on a branch with a HEAD and no operation in progress.</summary>
    private bool CanEditHistory => Ready && Session is { Location.IsBare: false, Status: { Operation: null, Branch: not null, Head: not null } };

    private string? BranchesBlocked() =>
        NotReadyReason()
        ?? (Session is { Location.IsBare: true } ? "A bare repository has no checked-out branch"
            : Session?.Status.Operation is { } operation ? $"{operation}. Finish it first" : null);

    /// <summary>
    /// Choosing a branch: the current one does nothing, one checked out elsewhere opens that worktree, else switch. With
    /// uncommitted changes (untracked files count) the user chooses first: stash them, or bring them along.
    /// </summary>
    private async Task SwitchAsync(BranchItem? item)
    {
        if (item == null || item.IsCurrent || Session is not { } session)
            return;
        if (item.IsCheckedOutElsewhere(session.CheckoutPath))
        {
            OpenWithNotice(item.Branch.WorktreePath!, $"{item.Branch.Name} is already checked out in {item.Branch.WorktreePath}.");
            return;
        }
        var name = item.Branch.Name;
        if (session.Status.Changes.Count > 0)
        {
            await SwitchWithChangesAsync(session, name).ConfigureAwait(true);
            return;
        }
        await RunWriteAsync($"Switching to {name}…", operation => WithProgress(operation, $"Switching to {name}",
                progress => session.Git.SwitchAsync(session.Location, name, progress, operation.Token)), $"Switched to {name}",
            OperationOptions.UncancellableWrite).ConfigureAwait(true);
    }

    private async Task NewBranchAsync()
    {
        _title.CloseFlyouts();
        if (Session is not { } session)
            return;
        // The dialog opens at once with the cached branch names; they are read again behind it.
        static HashSet<string> Names(IEnumerable<BranchReference> branches) =>
            branches.Select(branch => branch.Name).ToHashSet(StringComparer.Ordinal);
        var dialog = new NewBranchDialog(session.WorktreeName, session.Status.Head, Names(_title.CachedInventory?.Branches ?? []));
        var shown = _dialogs.ShowAsync(dialog);
        LoadBehind(dialog, session, "Reading branches…", token => _title.ReadInventoryAsync(session, token),
            inventory => dialog.UpdateExisting(Names(inventory.Branches)));
        if (!await shown.ConfigureAwait(true) || !CanStillWrite(session))
            return;
        var name = dialog.Name.Text.Trim();
        await RunWriteAsync("Creating branch…", _ => session.Git.CreateBranchAsync(session.Location, name), $"Switched to {name}",
            OperationOptions.UncancellableWrite).ConfigureAwait(true);
    }

    /// <summary>"Merge into current…": the row is the source; confirms naming both branches; Git fast-forwards when it can.</summary>
    private async Task MergeAsync(BranchItem? item)
    {
        _title.CloseFlyouts();
        if (item == null || Session is not { Status: { Branch: { } current, Head: { } head } } session)
            return;
        var source = item.Branch.Name;
        if (!await _dialogs.ConfirmAsync($"Merge {source} into {current}?",
                "Git fast-forwards when it can and otherwise creates a merge commit. If there are conflicts, the merge stops for you to resolve them.",
                $"{source} → {current}", "Merge").ConfigureAwait(true) || !CanStillWrite(session))
            return;
        if (Session?.Status.Head != head)
        {
            _operations.ShowNotice(CheckoutChanged);
            return;
        }
        await RunWriteAsync($"Merging {source} into {current}…", operation => WithProgress(operation, $"Merging {source} into {current}",
                progress => session.Git.MergeBranchAsync(session.Location, current, head, source, progress, operation.Token)),
            $"Merged {source} into {current}", OperationOptions.UncancellableWrite).ConfigureAwait(true);
    }

    /// <summary>"Delete…": a branch no worktree has checked out; Git deletes it only when merged (R32 "Choose a merged local branch").</summary>
    private async Task DeleteBranchAsync(BranchItem? item)
    {
        _title.CloseFlyouts();
        if (item == null || item.IsCurrent || item.Branch.WorktreePath != null || Session is not { } session)
            return;
        var name = item.Branch.Name;
        if (!await _dialogs.ConfirmAsync($"Delete branch {name}?",
                "Git deletes it only if its commits are merged into its upstream or the current branch; otherwise nothing changes.",
                name, "Delete branch", destructive: true).ConfigureAwait(true) || !CanStillWrite(session))
            return;
        await RunWriteAsync("Deleting branch…", _ => session.Git.DeleteBranchAsync(session.Location, name), $"Deleted {name}",
            OperationOptions.UncancellableWrite).ConfigureAwait(true);
    }
}
