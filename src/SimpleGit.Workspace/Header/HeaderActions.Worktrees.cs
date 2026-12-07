using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;

namespace SimpleGit.Workspace.Header;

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
        // The cached rows, so the dialog opens at once; read only when nothing was read yet for this repository.
        var trees = _title.CachedInventory?.Worktrees ?? await ReadAsync("Reading worktrees…",
            token => session.Git.ListWorktreesAsync(session.Location, token)).ConfigureAwait(true);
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
        // The dialog opens at once with the cached branches; they and the remote branches are read again behind it.
        var current = session.Status.Branch;
        List<string> StartPoints(IReadOnlyList<BranchReference> branches, BranchDetails? details)
        {
            var starts = new List<string> { current ?? "HEAD" };
            starts.AddRange(branches.Select(branch => branch.Name).Where(name => name != current));
            starts.AddRange(details?.RemoteBranches ?? []);
            return starts;
        }
        var cached = _title.CachedInventory?.Branches ?? [];
        var dialog = new NewWorktreeDialog(session.RepositoryName, session.MainPath, cached,
            StartPoints(cached, _title.CachedBranchDetails), initialBranch);
        var shown = _dialogs.ShowAsync(dialog);
        LoadBehind(dialog, session, "Reading branches…", async token =>
        {
            var details = _title.ReadBranchDetailsAsync(session, token);
            var branches = (await _title.ReadInventoryAsync(session, token).ConfigureAwait(false)).Branches;
            return (Branches: branches, Details: await details.ConfigureAwait(false));
        }, read => dialog.UpdateBranches(read.Branches, StartPoints(read.Branches, read.Details)));
        if (!await shown.ConfigureAwait(true) || !CanStillWrite(session))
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
    /// "Delete…": confirms naming the folder. The confirmation opens at once and checks behind it that the worktree is
    /// still a clean, unlocked linked worktree (a dirty one gets an explanation instead of a Git error) and, for the
    /// open worktree, that another checkout is present; Delete waits for that check and is disabled when it fails.
    /// Deleting the open worktree runs Git from the main checkout (or another present one) and opens it afterwards (R32).
    /// </summary>
    private async Task DeleteAsync(WorktreeItem? item)
    {
        _title.CloseFlyouts();
        if (Session is not { } session || await TargetAsync(item, WorktreeRules.CanDelete).ConfigureAwait(true) is not { } tree)
            return;
        var isActive = PathKeys.Same(tree.Path, session.CheckoutPath);
        var dialog = new DeleteWorktreeDialog(tree);
        var shown = _dialogs.ShowAsync(dialog);
        LoadBehind(dialog, session, $"Checking {tree.Name}…", async token =>
        {
            var trees = await session.Git.ListWorktreesAsync(session.Location, token).ConfigureAwait(false);
            var listed = trees.FirstOrDefault(candidate => PathKeys.Same(candidate.Path, tree.Path));
            if (listed == null || !WorktreeRules.CanDelete(listed))
                return (Trees: trees, Listed: listed, Status: (RepositoryStatus?)null);
            var location = await session.Git.OpenAsync(tree.Path, token).ConfigureAwait(false);
            var status = await session.Git.GetStatusAsync(location, token).ConfigureAwait(false);
            return (Trees: trees, Listed: listed, Status: status);
        }, check =>
        {
            var changed = check.Status?.Changes.Count ?? 0;
            var fallback = WorktreeRules.DeleteFallback(check.Trees, tree);
            if (check.Listed == null || check.Status == null)
                dialog.Refuse(check.Listed is { IsLocked: true }
                    ? $"{tree.Name} is locked. Git does not delete a locked worktree; unlock it first."
                    : $"{tree.Name} is no longer a worktree Git can delete.");
            else if (changed > 0)
                dialog.Refuse($"{tree.Name} has uncommitted changes. Git deletes only clean worktrees: commit, stash or discard " +
                              $"the {changed:N0} changed {(changed == 1 ? "file" : "files")} first.");
            else if (isActive && fallback == null)
                dialog.Refuse("Open a different checkout before removing this one.");
            else
                dialog.Passed(fallback);
        }, error => dialog.Refuse(OperationError.From(error).Summary));
        if (!await shown.ConfigureAwait(true) || !CanStillWrite(session))
            return;
        var target = dialog.Fallback;
        if (isActive && target == null)
            return;
        await RunWriteAsync("Deleting worktree…", async _ =>
        {
            var location = isActive ? await session.Git.OpenAsync(target!.Path).ConfigureAwait(true) : session.Location;
            await session.Git.RemoveWorktreeAsync(location, tree).ConfigureAwait(true);
        }, $"Deleted worktree {tree.Name}", OperationOptions.UncancellableWrite,
            isActive ? () => OpenWithNotice(target!.Path, $"Deleted worktree {tree.Name}") : null).ConfigureAwait(true);
    }
}
