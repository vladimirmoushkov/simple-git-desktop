using System.IO;
using System.Windows;
using System.Windows.Controls;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public partial class MainWindow
{
    private Worktree? ActiveWorktree => _worktrees.FirstOrDefault(tree => SamePath(tree.Path, _repository?.CommandDirectory));

    private void UpdateWorktreeControls()
    {
        var ready = _repository != null && _git != null && !_writing && _openRead == null;
        var selected = ActiveWorktree;
        var linked = selected is { IsMain: false, IsBare: false, IsPrunable: false };
        NewWorktreeItem.IsEnabled = ready;
        MoveWorktreeItem.Visibility = linked && !selected!.IsLocked ? Visibility.Visible : Visibility.Collapsed;
        LockWorktreeItem.Visibility = MoveWorktreeItem.Visibility;
        RemoveWorktreeItem.IsEnabled = ready && _worktrees.Any(CanDeleteWorktree);
        UnlockWorktreeItem.Visibility = linked && selected!.IsLocked ? Visibility.Visible : Visibility.Collapsed;
        DeleteBranchItem.IsEnabled = ready && _branches.Any(CanDeleteBranch);
        MergeBranchItem.IsEnabled = CanEditHistory() && _branches.Any(branch => branch.Name != CurrentBranchName());
    }

    private static bool CanDeleteWorktree(Worktree tree) =>
        !tree.IsMain && !tree.IsBare && !tree.IsLocked && !tree.IsPrunable;

    private bool CanDeleteBranch(BranchReference branch) => branch.WorktreePath == null && branch.Name != CurrentBranchName();

    private async void OnNewWorktree(object sender, RoutedEventArgs e)
    {
        WorktreePicker.IsDropDownOpen = false;
        if (_repository is not { } target || _writing)
            return;

        var fields = ClientDialogs.Prompt(this, "Create worktree",
            "Choose a branch or type a new one. For a new branch, enter its starting branch, tag, or commit.",
            "Create", new FormField("_Branch", Choices: _branches.Select(item => item.Name).ToArray()),
            new FormField("_Start point", _status?.Branch ?? "HEAD"),
            new FormField("_Worktree folder", Browse: BrowseFor.Folder));
        if (fields == null || string.IsNullOrWhiteSpace(fields[0]) || string.IsNullOrWhiteSpace(fields[2]))
            return;

        var name = fields[0];
        var existing = _branches.FirstOrDefault(branch => branch.Name == name);
        if (existing?.WorktreePath is { } occupied)
        {
            await OpenPathAsync(occupied);
            if (_error == null)
                SetFooter($"{name} is already checked out in {occupied}.");
            return;
        }

        string? start = existing != null ? null : fields[1];
        if (existing == null && string.IsNullOrWhiteSpace(start))
            start = "HEAD";
        await RunWriteAsync("Creating worktree", $"Worktree created at {fields[2]}",
            () => _git!.AddWorktreeAsync(target, fields[2], name, start),
            () => OpenPathAsync(fields[2]));
    }

    private async void OnMoveWorktree(object sender, RoutedEventArgs e)
    {
        WorktreePicker.IsDropDownOpen = false;
        if (_repository is not { } target || ActiveWorktree is not { } tree)
            return;
        var value = ClientDialogs.Prompt(this, "Move worktree",
            $"Current checkout: {tree.Path}\n\nChoose a parent folder or type a new checkout path.",
            "Move",
            new FormField("_New folder", Browse: BrowseFor.Folder));
        if (value == null || value[0].Length == 0)
            return;

        var isActive = SamePath(tree.Path, target.WorktreePath);
        string destination;
        try
        {
            destination = Path.GetFullPath(value[0]);
            if (Directory.Exists(destination))
                destination = Path.Combine(destination, tree.Name);
            if (Path.Exists(destination))
                throw new IOException("An item already exists at the destination path.");
        }
        catch (Exception ex) when (IsWorkflowError(ex))
        {
            ReportError(ex);
            return;
        }

        await RunWriteAsync("Moving worktree", "Worktree moved",
            () => _git!.MoveWorktreeAsync(target, tree, destination),
            isActive ? () => OpenPathAsync(destination) : () => RefreshAsync());
    }

    private async void OnLockWorktree(object sender, RoutedEventArgs e)
    {
        WorktreePicker.IsDropDownOpen = false;
        if (_repository is not { } target || ActiveWorktree is not { } tree)
            return;
        var value = ClientDialogs.Prompt(this, "Lock worktree", tree.Path, "Lock",
            new FormField("_Reason (optional)"));
        if (value != null)
            await RunWriteAsync("Locking worktree", "Worktree locked", () => _git!.LockWorktreeAsync(target, tree, value[0]));
    }

    private async void OnUnlockWorktree(object sender, RoutedEventArgs e)
    {
        WorktreePicker.IsDropDownOpen = false;
        if (_repository is { } target && ActiveWorktree is { } tree)
            await RunWriteAsync("Unlocking worktree", "Worktree unlocked", () => _git!.UnlockWorktreeAsync(target, tree));
    }

    private async void OnRemoveWorktree(object sender, RoutedEventArgs e)
    {
        WorktreePicker.IsDropDownOpen = false;
        if (_repository is not { } target || _git is not { } git || _writing)
            return;
        var candidates = _worktrees.Where(CanDeleteWorktree).ToArray();
        if (candidates.Length == 0)
            return;

        var choice = ClientDialogs.Prompt(this, "Delete worktree",
            "Git removes the directory of a clean linked checkout.", "Delete",
            new FormField("_Worktree folder", ActiveWorktree is { } active && CanDeleteWorktree(active) ? active.Path : candidates[0].Path,
                Choices: candidates.Select(item => item.Path).ToArray(), FixedChoices: true));
        var tree = choice == null ? null : candidates.FirstOrDefault(item => SamePath(item.Path, choice[0]));
        if (tree == null || !ReferenceEquals(_repository, target))
            return;

        var isActive = SamePath(tree.Path, target.CommandDirectory);
        var fallback = _worktrees.FirstOrDefault(item => item.IsMain && !item.IsPrunable)
            ?? _worktrees.FirstOrDefault(item => !item.IsPrunable && !SamePath(item.Path, tree.Path));
        if (isActive && fallback == null)
        {
            SetFooter("Open a different checkout before removing this one.");
            return;
        }

        await RunWriteAsync("Deleting worktree", "Worktree deleted", async () =>
        {
            var commandTarget = isActive ? await git.OpenAsync(fallback!.Path) : target;
            await git.RemoveWorktreeAsync(commandTarget, tree);
        }, isActive ? () => OpenPathAsync(fallback!.Path) : () => RefreshAsync());
    }

    private async void OnDeleteBranch(object sender, RoutedEventArgs e)
    {
        BranchPicker.IsDropDownOpen = false;
        if (_repository is not { } target || _git is not { } git || _writing)
            return;
        var names = _branches.Where(CanDeleteBranch).Select(branch => branch.Name).ToArray();
        if (names.Length == 0)
            return;
        var choice = ClientDialogs.Prompt(this, "Delete branch", "Choose a merged local branch.", "Delete",
            new FormField("_Branch", names[0], Choices: names, FixedChoices: true));
        if (choice != null && names.Contains(choice[0], StringComparer.Ordinal) && ReferenceEquals(_repository, target))
            await RunWriteAsync("Deleting branch", $"Deleted {choice[0]}", () => git.DeleteBranchAsync(target, choice[0]));
    }
}
