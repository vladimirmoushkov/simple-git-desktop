using System.ComponentModel;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Selectors;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Shell;

/// <summary>
/// Title bar: the repository, worktree and branch chips with their selectors, and the sync button.
/// Selecting a repository or worktree opens it through the latest-wins path; branch switching and every row and
/// footer action are commands (<see cref="RepositoryCommands"/>). Owner: header feature. UI thread.
/// </summary>
public sealed class TitleBarViewModel : ObservableObject
{
    private readonly WorkspaceController _workspace;
    private readonly CommandRegistry _commands;
    private readonly OperationTracker _operations;
    private string? _cachedCommonDirectory;
    private string _repositoryText = "Open a repository";
    private string _repositoryTooltip = "Choose a repository";
    private string _worktreeText = "";
    private string _worktreeTooltip = "";
    private string _branchText = "";
    private string _branchTooltip = "";

    public TitleBarViewModel(IUiDispatcher ui, WorkspaceController workspace, CommandRegistry commands, TimeProvider time)
    {
        _workspace = workspace;
        _commands = commands;
        _operations = workspace.Operations;
        Sync = new SyncViewModel(commands);

        Repositories = new SelectorViewModel<RepositoryItem>(ui, "Repositories", "Find a repository",
            "Add an existing checkout or clone a repository.", null, null, AcceptRepositoryAsync,
            [commands[RepositoryCommands.AddExisting], commands[RepositoryCommands.Clone], commands[RepositoryCommands.Initialize]],
            time);
        Worktrees = new SelectorViewModel<WorktreeItem>(ui, "Worktrees", "Find a worktree", "No worktrees",
            ReadStampAsync, ReadWorktreesAsync, AcceptWorktreeAsync, [commands[RepositoryCommands.NewWorktree]], time);
        Branches = new SelectorViewModel<BranchItem>(ui, "Branches", "Find a branch", "No local branches",
            ReadStampAsync, ReadBranchesAsync, AcceptBranchAsync, [commands[RepositoryCommands.NewBranch]], time);

        Repositories.BeforeOpen = LoadRepositories;
        workspace.PropertyChanged += OnWorkspaceChanged;
        _operations.StateChanged += () => Raise(nameof(CanSwitch));
        Update();
    }

    public SelectorViewModel<RepositoryItem> Repositories { get; }
    public SelectorViewModel<WorktreeItem> Worktrees { get; }
    public SelectorViewModel<BranchItem> Branches { get; }
    public SyncViewModel Sync { get; }

    public bool HasSession => _workspace.HasSession;

    /// <summary>Switching checkout is disabled while a write runs (inconsistency 9).</summary>
    public bool CanSwitch => !_operations.IsWriting;

    public string RepositoryText { get => _repositoryText; private set => Set(ref _repositoryText, value); }
    public string RepositoryTooltip { get => _repositoryTooltip; private set => Set(ref _repositoryTooltip, value); }
    public string WorktreeText { get => _worktreeText; private set => Set(ref _worktreeText, value); }
    public string WorktreeTooltip { get => _worktreeTooltip; private set => Set(ref _worktreeTooltip, value); }
    public string BranchText { get => _branchText; private set => Set(ref _branchText, value); }
    public string BranchTooltip { get => _branchTooltip; private set => Set(ref _branchTooltip, value); }

    private void OnWorkspaceChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName == nameof(WorkspaceController.Session))
            Update();
    }

    private void Update()
    {
        var session = _workspace.Session;
        Raise(nameof(HasSession));
        Sync.Update(session);
        if (session == null)
        {
            RepositoryText = "Open a repository";
            RepositoryTooltip = $"Choose a repository ({_commands[RepositoryCommands.ShowRepositories].GestureText})";
            WorktreeText = BranchText = "";
            return;
        }
        if (_cachedCommonDirectory != null && !PathKeys.Same(_cachedCommonDirectory, session.Location.CommonDirectory))
        {
            Worktrees.Invalidate();
            Branches.Invalidate();
        }
        _cachedCommonDirectory = session.Location.CommonDirectory;
        RepositoryText = session.RepositoryName;
        RepositoryTooltip = $"{session.RepositoryName}\n{session.MainPath}";
        WorktreeText = session.WorktreeName;
        WorktreeTooltip = $"Choose or manage a worktree\n{session.CheckoutPath}";
        BranchText = session.BranchName;
        BranchTooltip = session.Status.Upstream is { } upstream
            ? $"Choose or manage a branch\n{session.BranchName} → {upstream}"
            : $"Choose or manage a branch\n{session.BranchName}";
    }

    /// <summary>The repository flyout opened: rows come from the registry in settings (no Git process).</summary>
    public void LoadRepositories()
    {
        var session = _workspace.Session;
        var entries = _workspace.Settings.Current.Recent.ToList();
        if (session != null && !entries.Any(entry => PathKeys.Same(entry.CommonDirectory, session.Location.CommonDirectory)))
            entries.Insert(0, new RecentRepository(session.Location.CommonDirectory, session.MainPath, session.CheckoutPath));
        var items = entries.Select(entry =>
        {
            var item = new RepositoryItem(entry, session != null && PathKeys.Same(entry.CommonDirectory, session.Location.CommonDirectory));
            item.SetActions([_commands[RepositoryCommands.RepositorySettings], _commands[RepositoryCommands.RemoveRepository]]);
            return item;
        }).ToArray();
        Repositories.SetItems(items);
    }

    private Task<string> ReadStampAsync(CancellationToken token)
    {
        var session = _workspace.Session ?? throw new InvalidOperationException("No repository is open.");
        var generation = _workspace.Generation;
        return Task.Run(() => $"{session.CheckoutPath}|{RepositoryStamp.Read(session.Location, generation)}", token);
    }

    private async Task<IReadOnlyList<WorktreeItem>> ReadWorktreesAsync(CancellationToken token)
    {
        var session = _workspace.Session ?? throw new InvalidOperationException("No repository is open.");
        var trees = await session.Git.ListWorktreesAsync(session.Location, token).ConfigureAwait(false);
        return trees.Select(tree =>
        {
            var item = new WorktreeItem(tree, PathKeys.Same(tree.Path, session.CheckoutPath));
            if (item.IsLinked)
                item.SetActions([
                    _commands[tree.IsLocked ? RepositoryCommands.UnlockWorktree : RepositoryCommands.LockWorktree],
                    _commands[RepositoryCommands.MoveWorktree], _commands[RepositoryCommands.DeleteWorktree]]);
            return item;
        }).ToArray();
    }

    private async Task<IReadOnlyList<BranchItem>> ReadBranchesAsync(CancellationToken token)
    {
        var session = _workspace.Session ?? throw new InvalidOperationException("No repository is open.");
        var branches = await session.Git.ListBranchesAsync(session.Location, token).ConfigureAwait(false);
        var current = session.Status.Branch;
        var list = branches.Select(branch =>
        {
            var isCurrent = branch.Name == current;
            var item = new BranchItem(branch, isCurrent, session.CheckoutPath);
            if (!isCurrent)
                item.SetActions([_commands[RepositoryCommands.MergeBranch], _commands[RepositoryCommands.DeleteBranch]]);
            return item;
        }).ToList();
        // An unborn current branch is not listed by for-each-ref: show it first (R32 behaviour).
        if (current != null && !list.Any(item => item.IsCurrent))
            list.Insert(0, new BranchItem(new BranchReference(current, session.CheckoutPath), true, session.CheckoutPath));
        return list;
    }

    private Task AcceptRepositoryAsync(RepositoryItem item)
    {
        if (!item.IsCurrent)
            _workspace.Open(item.OpenPath);
        return Task.CompletedTask;
    }

    private Task AcceptWorktreeAsync(WorktreeItem item)
    {
        if (!item.IsCurrent)
            _workspace.Open(item.Tree.Path);
        return Task.CompletedTask;
    }

    private async Task AcceptBranchAsync(BranchItem item)
    {
        var session = _workspace.Session;
        if (item.IsCurrent || session == null)
            return;
        if (item.IsCheckedOutElsewhere(session.CheckoutPath))
        {
            // Routing (R32): a branch checked out in another worktree opens that worktree.
            _operations.ShowNotice($"{item.Branch.Name} is checked out in {item.Branch.WorktreePath}");
            _workspace.Open(item.Branch.WorktreePath!);
            return;
        }
        var command = _commands[RepositoryCommands.SwitchBranch];
        if (!await command.ExecuteAsync(item).ConfigureAwait(true))
            _operations.ShowNotice(command.IsImplemented ? command.Tooltip : $"Switching branches is {AppCommand.NotAvailable.ToLowerInvariant()}");
    }
}
