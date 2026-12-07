using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Selectors;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Header;

// Worktrees: new, lock, unlock, move, delete (PARITY §2, MainWindow.Worktrees.cs).
public sealed partial class HeaderActions
{
    private void AttachWorktrees()
    {
        _commands[RepositoryCommands.NewWorktree].SetHandler(_ => NewWorktreeAsync(), _ => Ready, _ => NotReadyReason());
        _commands[RepositoryCommands.LockWorktree].SetHandler(parameter => LockAsync(Item<WorktreeItem>(parameter)),
            parameter => Ready && (parameter is not WorktreeItem item || WorktreeRules.CanLock(item.Tree)), _ => NotReadyReason());
        _commands[RepositoryCommands.UnlockWorktree].SetHandler(parameter => UnlockAsync(Item<WorktreeItem>(parameter)),
            parameter => Ready && (parameter is not WorktreeItem item || WorktreeRules.CanUnlock(item.Tree)), _ => NotReadyReason());
        _commands[RepositoryCommands.MoveWorktree].SetHandler(parameter => MoveAsync(Item<WorktreeItem>(parameter)),
            parameter => Ready && (parameter is not WorktreeItem item || WorktreeRules.CanMove(item.Tree)), _ => NotReadyReason());
        _commands[RepositoryCommands.DeleteWorktree].SetHandler(parameter => DeleteAsync(Item<WorktreeItem>(parameter)),
            parameter => Ready && (parameter is not WorktreeItem item || WorktreeRules.CanDelete(item.Tree)), _ => NotReadyReason());
    }

    /// <summary>The row's worktree, or (from a shortcut or menu without a row) the open one when it is linked.</summary>
    private async Task<Worktree?> TargetAsync(WorktreeItem? item, Func<Worktree, bool> rule)
    {
        if (item != null)
            return rule(item.Tree) ? item.Tree : null;
        if (Session is not { } session)
            return null;
        var trees = await ReadAsync("Reading worktrees…", token => session.Git.ListWorktreesAsync(session.Location, token))
            .ConfigureAwait(true);
        return trees?.FirstOrDefault(tree => PathKeys.Same(tree.Path, session.CheckoutPath) && rule(tree));
    }

    /// <summary>
    /// "New worktree…": an existing branch gets a worktree as is; a new branch starts at the chosen start point; a
    /// branch already checked out elsewhere opens that worktree instead (R32 routing). The new worktree opens.
    /// </summary>
    private async Task NewWorktreeAsync(string? initialBranch = null)
    {
        _title.CloseFlyouts();
        if (Session is not { } session)
            return;
        var read = await ReadAsync("Reading branches…", async token =>
        {
            var details = BranchInventory.ReadAsync(session.Location, token);
            var branches = await session.Git.ListBranchesAsync(session.Location, token).ConfigureAwait(false);
            return new Tuple<IReadOnlyList<BranchReference>, BranchDetails>(branches, await details.ConfigureAwait(false));
        }).ConfigureAwait(true);
        if (read == null || !SameCheckout(session))
            return;
        var (branches, details) = (read.Item1, read.Item2);
        var current = session.Status.Branch;
        var starts = new List<string> { current ?? "HEAD" };
        starts.AddRange(branches.Select(branch => branch.Name).Where(name => name != current));
        starts.AddRange(details.RemoteBranches);
        var dialog = new NewWorktreeDialog(session.RepositoryName, session.MainPath, branches, starts, initialBranch);
        if (!await _dialogs.ShowAsync(dialog).ConfigureAwait(true) || !CanStillWrite(session))
            return;

        var name = dialog.Branch.Text.Trim();
        if (dialog.OccupiedBy is { } occupied)
        {
            OpenWithNotice(occupied, $"{name} is already checked out in {occupied}.");
            return;
        }
        var folder = Path.GetFullPath(dialog.Folder.Text.Trim());
        var start = dialog.Existing != null ? null : dialog.StartPoint.Selected as string ?? "HEAD";
        var lockAfter = dialog.Lock.IsChecked;
        await RunWriteAsync("Creating worktree…", async operation =>
        {
            await WithProgress(operation, "Creating worktree",
                progress => session.Git.AddWorktreeAsync(session.Location, folder, name, start, progress, operation.Token)).ConfigureAwait(true);
            if (lockAfter)
            {
                operation.Report("Locking the new worktree…");
                var trees = await session.Git.ListWorktreesAsync(session.Location).ConfigureAwait(true);
                if (trees.FirstOrDefault(tree => PathKeys.Same(tree.Path, folder)) is { } created)
                    await session.Git.LockWorktreeAsync(session.Location, created, null).ConfigureAwait(true);
            }
        }, null, OperationOptions.UncancellableWrite, () => OpenWithNotice(folder, $"Worktree created at {folder}")).ConfigureAwait(true);
    }

    /// <summary>"Lock…" with an optional reason (R32 asked "Reason (optional)").</summary>
    private async Task LockAsync(WorktreeItem? item)
    {
        _title.CloseFlyouts();
        if (Session is not { } session || await TargetAsync(item, WorktreeRules.CanLock).ConfigureAwait(true) is not { } tree)
            return;
        var dialog = new LockWorktreeDialog(tree);
        if (!await _dialogs.ShowAsync(dialog).ConfigureAwait(true) || !CanStillWrite(session))
            return;
        var reason = dialog.Reason.Text.Trim();
        await RunWriteAsync("Locking worktree…", _ => session.Git.LockWorktreeAsync(session.Location, tree, reason),
            $"Locked {tree.Name}", OperationOptions.UncancellableWrite).ConfigureAwait(true);
    }

    /// <summary>"Unlock": no prompt (R32).</summary>
    private async Task UnlockAsync(WorktreeItem? item)
    {
        _title.CloseFlyouts();
        if (Session is not { } session || await TargetAsync(item, WorktreeRules.CanUnlock).ConfigureAwait(true) is not { } tree)
            return;
        await RunWriteAsync("Unlocking worktree…", _ => session.Git.UnlockWorktreeAsync(session.Location, tree),
            $"Unlocked {tree.Name}", OperationOptions.UncancellableWrite).ConfigureAwait(true);
    }

    /// <summary>"Move…": into a parent folder (under the worktree's name) or to a new path; the moved worktree reopens if it was open.</summary>
    private async Task MoveAsync(WorktreeItem? item)
    {
        _title.CloseFlyouts();
        if (Session is not { } session || await TargetAsync(item, WorktreeRules.CanMove).ConfigureAwait(true) is not { } tree)
            return;
        var dialog = new MoveWorktreeDialog(tree);
        if (!await _dialogs.ShowAsync(dialog).ConfigureAwait(true) || dialog.Destination is not { } destination || !CanStillWrite(session))
            return;
        var isActive = PathKeys.Same(tree.Path, session.CheckoutPath);
        await RunWriteAsync("Moving worktree…", _ => session.Git.MoveWorktreeAsync(session.Location, tree, destination),
            $"Moved {tree.Name} to {destination}", OperationOptions.UncancellableWrite,
            isActive ? () => OpenWithNotice(destination, $"Moved {tree.Name} to {destination}") : null).ConfigureAwait(true);
    }

    /// <summary>
    /// "Delete…": only a clean linked worktree (checked first, so a dirty one gets an explanation instead of a Git
    /// error); confirms naming the folder; deleting the open worktree runs Git from the main checkout (or another
    /// present one) and opens it afterwards (R32).
    /// </summary>
    private async Task DeleteAsync(WorktreeItem? item)
    {
        _title.CloseFlyouts();
        if (Session is not { } session || await TargetAsync(item, WorktreeRules.CanDelete).ConfigureAwait(true) is not { } tree)
            return;
        var check = await ReadAsync($"Checking {tree.Name}…", async token =>
        {
            var trees = await session.Git.ListWorktreesAsync(session.Location, token).ConfigureAwait(false);
            var location = await session.Git.OpenAsync(tree.Path, token).ConfigureAwait(false);
            var status = await session.Git.GetStatusAsync(location, token).ConfigureAwait(false);
            return new Tuple<IReadOnlyList<Worktree>, RepositoryStatus>(trees, status);
        }).ConfigureAwait(true);
        if (check == null || !SameCheckout(session))
            return;
        var (trees, status) = (check.Item1, check.Item2);
        if (status.Changes.Count > 0)
        {
            await _dialogs.ShowMessageAsync($"{tree.Name} has uncommitted changes",
                $"Git deletes only clean worktrees. Commit, stash or discard the {status.Changes.Count:N0} changed " +
                $"{(status.Changes.Count == 1 ? "file" : "files")} first." + Environment.NewLine + tree.Path).ConfigureAwait(true);
            return;
        }
        var isActive = PathKeys.Same(tree.Path, session.CheckoutPath);
        var fallback = WorktreeRules.DeleteFallback(trees, tree);
        if (isActive && fallback == null)
        {
            _operations.ShowNotice("Open a different checkout before removing this one.");
            return;
        }
        var branch = tree.Branch is { } name ? $"Commits on {name} stay in the repository." : "Its commits stay in the repository.";
        if (!await _dialogs.ConfirmAsync($"Delete worktree {tree.Name}?", $"Git removes this folder and its files. {branch}",
                tree.Path, "Delete worktree", destructive: true).ConfigureAwait(true) || !CanStillWrite(session))
            return;
        await RunWriteAsync("Deleting worktree…", async _ =>
        {
            var target = isActive ? await session.Git.OpenAsync(fallback!.Path).ConfigureAwait(true) : session.Location;
            await session.Git.RemoveWorktreeAsync(target, tree).ConfigureAwait(true);
        }, $"Deleted worktree {tree.Name}", OperationOptions.UncancellableWrite,
            isActive ? () => OpenWithNotice(fallback!.Path, $"Deleted worktree {tree.Name}") : null).ConfigureAwait(true);
    }
}
