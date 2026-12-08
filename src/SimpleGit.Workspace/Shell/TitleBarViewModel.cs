using System.ComponentModel;
using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Dialogs;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Selectors;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Threading;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Shell;

/// <summary>
/// Title bar: the repository, worktree and branch chips with their selectors, and the sync button.
/// Selecting a repository or worktree opens it through the latest-wins path; branch switching and every row and
/// footer action are commands (<see cref="RepositoryCommands"/>, implemented by <see cref="HeaderActions"/>).
/// Rows are read off the UI thread when a flyout opens, cached, and invalidated when the repository changes.
/// The repository's remotes are read in the background and cached per repository, so switching worktrees never
/// shows a provisional sync verb. Owner: header feature. UI thread.
/// </summary>
public sealed class TitleBarViewModel : ObservableObject
{
    private readonly IUiDispatcher _ui;
    private readonly WorkspaceController _workspace;
    private readonly CommandRegistry _commands;
    private readonly OperationTracker _operations;
    private readonly LatestRequest _remoteRead = new();
    private string? _cachedCommonDirectory;
    private (string CommonDirectory, IReadOnlyList<string> Names)? _remotes;
    private InventoryEntry? _inventory;
    private string _repositoryText = "Open a repository";
    private string _repositoryParentText = "";
    private string _repositoryTooltip = "Choose a repository";
    private string _worktreeText = "";
    private string _worktreeTooltip = "";
    private string _branchText = "";
    private string _branchTooltip = "";

    public TitleBarViewModel(IUiDispatcher ui, WorkspaceController workspace, CommandRegistry commands, TimeProvider time)
    {
        _ui = ui;
        _workspace = workspace;
        _commands = commands;
        _operations = workspace.Operations;
        Sync = new SyncViewModel(commands);
        SyncCard = new SyncCardViewModel(ui, time, () => workspace.Generation);

        Repositories = new SelectorViewModel<RepositoryItem>(ui, "Repositories", "Find a repository",
            "Add an existing checkout or clone a repository.", null, ReadRepositoriesAsync, AcceptRepositoryAsync,
            [commands[RepositoryCommands.AddExisting], commands[RepositoryCommands.Clone], commands[RepositoryCommands.Initialize]],
            time);
        Worktrees = new SelectorViewModel<WorktreeItem>(ui, "Worktrees", "Find a worktree", "No worktrees",
            ReadStampAsync, ReadWorktreesAsync, AcceptWorktreeAsync, [commands[RepositoryCommands.NewWorktree]], time);
        Branches = new SelectorViewModel<BranchItem>(ui, "Branches", "Find a branch", "No local branches",
            ReadStampAsync, ReadBranchesAsync, AcceptBranchAsync, [commands[RepositoryCommands.NewBranch]], time);

        // Rows from the registry show at once; the read then checks which folders still exist (off the UI thread).
        Repositories.BeforeOpen = LoadRepositories;
        workspace.PropertyChanged += OnWorkspaceChanged;
        _operations.StateChanged += () =>
        {
            Raise(nameof(CanSwitch));
            Raise(nameof(CanSwitchBranch));
        };
        Update();
    }

    public SelectorViewModel<RepositoryItem> Repositories { get; }
    public SelectorViewModel<WorktreeItem> Worktrees { get; }
    public SelectorViewModel<BranchItem> Branches { get; }
    public SyncViewModel Sync { get; }

    /// <summary>The commits card of the sync button (follows <see cref="Sync"/> and every status refresh).</summary>
    public SyncCardViewModel SyncCard { get; }

    /// <summary>The header's command handlers (set by <see cref="AttachActions"/>).</summary>
    public HeaderActions? Actions { get; private set; }

    /// <summary>
    /// The authentication slot of the clone dialog. The settings feature sets it to a factory of its authentication
    /// fields, which receives the dialog's URL field (the fields follow its text); without it the clone uses Git's defaults.
    /// </summary>
    public Func<TextField, IAuthenticationChoice>? AuthenticationChoice { get; set; }

    /// <summary>
    /// A repository was removed from the list (UI thread, common directory). Its registry entry, saved identity and
    /// saved authentication are already gone; owners of per-repository memory (the composer's draft) drop theirs.
    /// </summary>
    public event Action<string>? RepositoryRemoved;

    internal void RaiseRepositoryRemoved(string commonDirectory) => RepositoryRemoved?.Invoke(commonDirectory);

    public bool HasSession => _workspace.HasSession;

    /// <summary>The branch chip is shown for a checkout with a working tree (not for a bare repository).</summary>
    public bool ShowBranch => _workspace.Session is { Location.IsBare: false };

    /// <summary>Switching checkout is disabled while a write runs (inconsistency 9).</summary>
    public bool CanSwitch => !_operations.IsWriting;

    /// <summary>The branch chip: also disabled while a merge, rebase or other operation is in progress (R32).</summary>
    public bool CanSwitchBranch => !_operations.IsWriting && _workspace.Session is { Status.Operation: null };

    /// <summary>The repository's remotes, or null while they are being read.</summary>
    public IReadOnlyList<string>? Remotes =>
        _remotes is { } remotes && _workspace.Session is { } session && PathKeys.Same(remotes.CommonDirectory, session.Location.CommonDirectory)
            ? remotes.Names : null;

    public string RepositoryText { get => _repositoryText; private set => Set(ref _repositoryText, value); }

    /// <summary>For an open submodule, its superproject before its name in the chip ("platform ›", muted); else empty.</summary>
    public string RepositoryParentText
    {
        get => _repositoryParentText;
        private set { if (Set(ref _repositoryParentText, value)) Raise(nameof(HasRepositoryParent)); }
    }

    public bool HasRepositoryParent => _repositoryParentText.Length > 0;
    public string RepositoryTooltip { get => _repositoryTooltip; private set => Set(ref _repositoryTooltip, value); }
    public string WorktreeText { get => _worktreeText; private set => Set(ref _worktreeText, value); }
    public string WorktreeTooltip { get => _worktreeTooltip; private set => Set(ref _worktreeTooltip, value); }
    public string BranchText { get => _branchText; private set => Set(ref _branchText, value); }
    public string BranchTooltip { get => _branchTooltip; private set => Set(ref _branchTooltip, value); }

    /// <summary>Connects the command handlers that need dialogs and the platform (called once by the shell).</summary>
    public HeaderActions AttachActions(DialogService dialogs, PlatformServices platform, SettingsFeature settings) =>
        Actions ??= new HeaderActions(this, _workspace, _commands, dialogs, platform, settings);

    /// <summary>Closes whichever selector flyout is open (an action is about to show a dialog).</summary>
    public void CloseFlyouts()
    {
        Repositories.RequestClose();
        Worktrees.RequestClose();
        Branches.RequestClose();
    }

    /// <summary>A write changed refs or worktrees: cached rows are re-read (now if a flyout is open).</summary>
    public void InvalidateLists()
    {
        Worktrees.Refresh();
        Branches.Refresh();
    }

    /// <summary>Re-reads the remotes (after a remote was added or removed).</summary>
    public void RefreshRemotes() => ReadRemotes(_workspace.Session, force: true);

    private void OnWorkspaceChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName == nameof(WorkspaceController.Session))
            Update();
    }

    private void Update()
    {
        var session = _workspace.Session;
        Raise(nameof(HasSession));
        Raise(nameof(ShowBranch));
        Raise(nameof(CanSwitchBranch));
        if (session == null)
        {
            _remoteRead.Cancel();
            Sync.Update(null, null);
            SyncCard.Update(null, Sync.State);
            RepositoryText = "Open a repository";
            RepositoryParentText = "";
            RepositoryTooltip = $"Choose a repository ({_commands[RepositoryCommands.ShowRepositories].GestureText})";
            WorktreeText = BranchText = "";
            _cachedCommonDirectory = null;
            Worktrees.Invalidate();
            Branches.Invalidate();
            return;
        }
        var sameRepository = _cachedCommonDirectory != null && PathKeys.Same(_cachedCommonDirectory, session.Location.CommonDirectory);
        if (_cachedCommonDirectory != null && !sameRepository)
        {
            Worktrees.Invalidate();
            Branches.Invalidate();
        }
        _cachedCommonDirectory = session.Location.CommonDirectory;
        RepositoryText = session.RepositoryName;
        RepositoryParentText = session.Superproject is { } parent ? $"{parent.Name} ›" : "";
        RepositoryTooltip = session.Superproject is { } superproject
            ? $"{session.RepositoryName}, a submodule of {superproject.Name}\n{session.MainPath}"
            : $"{session.RepositoryName}\n{session.MainPath}";
        WorktreeText = session.WorktreeName;
        var state = session.Location.IsBare ? "bare repository" : PathKeys.Same(session.CheckoutPath, session.MainPath) ? "main worktree" : "linked worktree";
        WorktreeTooltip = $"Choose or manage a worktree ({_commands[RepositoryCommands.ShowWorktrees].GestureText})\n{session.CheckoutPath}\n{state}";
        BranchText = session.BranchName;
        BranchTooltip = session.Status switch
        {
            { Operation: { } operation } => $"{operation}. Continue in a terminal.\n{session.BranchName}",
            { Upstream: { } upstream } => $"Choose or manage a branch ({_commands[RepositoryCommands.ShowBranches].GestureText})\n{session.BranchName} → {upstream}",
            _ => $"Choose or manage a branch ({_commands[RepositoryCommands.ShowBranches].GestureText})\n{session.BranchName}"
        };
        // Remotes: the cached list of this repository is used at once (no provisional verb when switching worktrees);
        // a new repository shows the neutral pending state until its remotes are read.
        Sync.Update(session, Remotes);
        SyncCard.Update(session, Sync.State);
        ReadRemotes(session, force: false);
    }

    /// <summary>
    /// Reads the remotes off the UI thread from the repository's inventory (Core's <see cref="GitRepositoryInventory"/>):
    /// while its stamp shows no change to references, configuration or worktrees, nothing is read again (every refresh
    /// changes the session). <paramref name="force"/> re-reads (after remotes were edited).
    /// </summary>
    private void ReadRemotes(WorkspaceSession? session, bool force)
    {
        if (session == null)
            return;
        var ticket = _remoteRead.Begin();
        if (force)
            _inventory = null;
        _ = Task.Run(async () =>
        {
            try
            {
                var names = (await InventoryAsync(session, ticket.Token).ConfigureAwait(false)).Remotes;
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent || _workspace.Session is not { } current ||
                        !PathKeys.Same(current.Location.CommonDirectory, session.Location.CommonDirectory))
                        return;
                    var changed = _remotes is not { } known || !PathKeys.Same(known.CommonDirectory, session.Location.CommonDirectory) ||
                                  !known.Names.SequenceEqual(names);
                    _remotes = (session.Location.CommonDirectory, names);
                    if (changed)
                        Raise(nameof(Remotes));
                    Sync.Update(current, names);
                    SyncCard.Update(current, Sync.State);
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (OperationTracker.IsReportable(ex))
            {
                // Unknown remotes must not leave the button pending forever: treat as none (Add remote… then explains).
                _ui.Post(() =>
                {
                    if (ticket.IsCurrent && _workspace.Session is { } current &&
                        PathKeys.Same(current.Location.CommonDirectory, session.Location.CommonDirectory) && Remotes == null)
                    {
                        _remotes = (session.Location.CommonDirectory, Array.Empty<string>());
                        Sync.Update(current, []);
                        SyncCard.Update(current, Sync.State);
                    }
                });
            }
        }, ticket.Token);
    }

    /// <summary>The cached inventory and the repository it belongs to (replaced as a whole; read from workers).</summary>
    private sealed record InventoryEntry(string CommonDirectory, GitRepositoryInventory Inventory);

    /// <summary>Upstreams and remote-tracking branches as last read, and the repository they belong to.</summary>
    private sealed record DetailsEntry(string CommonDirectory, BranchDetails Details);

    private DetailsEntry? _details;

    /// <summary>
    /// The open repository's branches, worktrees and remotes as last read (on every open and refresh, and for the
    /// flyouts), or null before the first read. A dialog opens at once with these and reads them again behind it.
    /// </summary>
    public GitRepositoryInventory? CachedInventory =>
        Volatile.Read(ref _inventory) is { } cached && _workspace.Session is { } session &&
        PathKeys.Same(cached.CommonDirectory, session.Location.CommonDirectory) ? cached.Inventory : null;

    /// <summary>The open repository's upstreams and remote-tracking branches as last read, or null.</summary>
    public BranchDetails? CachedBranchDetails =>
        Volatile.Read(ref _details) is { } cached && _workspace.Session is { } session &&
        PathKeys.Same(cached.CommonDirectory, session.Location.CommonDirectory) ? cached.Details : null;

    /// <summary>
    /// Reads the inventory of <paramref name="session"/>'s repository again (worker threads): Core returns the cached one
    /// at the cost of a file-system stamp when nothing that affects it changed. The cache is updated for the flyouts.
    /// </summary>
    public Task<GitRepositoryInventory> ReadInventoryAsync(WorkspaceSession session, CancellationToken token) =>
        InventoryAsync(session, token);

    /// <summary>Reads upstreams and remote-tracking branches again (worker threads) and caches them.</summary>
    public async Task<BranchDetails> ReadBranchDetailsAsync(WorkspaceSession session, CancellationToken token)
    {
        var details = await BranchInventory.ReadAsync(session.Location, token).ConfigureAwait(false);
        Volatile.Write(ref _details, new DetailsEntry(session.Location.CommonDirectory, details));
        return details;
    }

    /// <summary>
    /// Branches, worktrees and remotes of the open repository. Core compares its file-system stamp with the cached
    /// inventory's and returns the cached one when nothing that affects them changed (no Git process, no repository
    /// read); otherwise it reads them again. Worker threads.
    /// </summary>
    private async Task<GitRepositoryInventory> InventoryAsync(WorkspaceSession session, CancellationToken token)
    {
        var common = session.Location.CommonDirectory;
        var previous = Volatile.Read(ref _inventory) is { } cached && PathKeys.Same(cached.CommonDirectory, common) ? cached.Inventory : null;
        var inventory = await session.Git.ReadInventoryAsync(session.Location, previous, token).ConfigureAwait(false);
        Volatile.Write(ref _inventory, new InventoryEntry(common, inventory));
        return inventory;
    }

    /// <summary>
    /// The flyout rows' stamp: Core's <see cref="GitRepositoryStamp"/> components that can change worktree and branch rows
    /// (HEAD, references, configuration, worktree metadata), and the checkout (rows mark the current one).
    /// </summary>
    internal static string RowStamp(string checkout, GitRepositoryStamp stamp) =>
        $"{checkout}|{stamp.Head:x}|{stamp.References:x}|{stamp.Configuration:x}|{stamp.Worktrees:x}";

    /// <summary>The repository flyout opened: rows come from the registry at once (no disk or Git access).</summary>
    public void LoadRepositories()
    {
        _registryRows = RegistryRows(check: false);
        Repositories.SetItems(_registryRows);
    }

    private RepositoryItem[] _registryRows = [];

    private RepositoryItem[] RegistryRows(bool check)
    {
        var session = _workspace.Session;
        var superproject = session?.Superproject;
        var entries = _workspace.Settings.Current.Recent.ToList();
        // An open submodule is listed under its superproject (nested), not as a repository of its own.
        if (session != null && superproject == null && !entries.Any(entry => PathKeys.Same(entry.CommonDirectory, session.Location.CommonDirectory)))
            entries.Insert(0, new RecentRepository(session.Location.CommonDirectory, session.MainPath, session.CheckoutPath));
        if (superproject != null && !entries.Any(entry => Hosts(entry, superproject.Worktree)))
            entries.Insert(0, new RecentRepository(Path.Combine(superproject.Worktree, ".git"), superproject.Worktree, superproject.Worktree));
        var removable = _commands[RepositoryCommands.RemoveRepository];
        var settings = _commands[RepositoryCommands.RepositorySettings];
        var rows = entries.Select(entry =>
        {
            var current = session != null && superproject == null && PathKeys.Same(entry.CommonDirectory, session.Location.CommonDirectory);
            var item = check ? RepositoryItem.Check(entry, current) : new RepositoryItem(entry, current);
            item.SetActions(item.IsMissing ? [removable] : [settings, removable]);
            return item;
        }).ToList();
        if (session == null)
            return rows.ToArray();
        // The open repository's submodules (or, in a submodule, the open one) under the row of the repository that holds them.
        var host = superproject != null
            ? rows.FindIndex(row => Hosts(row.Entry, superproject.Worktree))
            : rows.FindIndex(row => row.IsCurrent);
        if (host < 0)
            return rows.ToArray();
        var nested = superproject != null
            ? [RepositoryItem.Submodule(superproject.Path, session.CheckoutPath, session.Location.CommonDirectory, null, true, isCurrent: true)]
            : _workspace.SubmoduleList.Items.OrderBy(item => item.Path, StringComparer.Ordinal).Select(item =>
                RepositoryItem.Submodule(item.Path, item.Entry.Directory, item.Entry.GitDirectory ?? item.Entry.Directory,
                    item.IsChecking ? null : item.StateText, item.IsInitialized, isCurrent: false)).ToList();
        rows.InsertRange(host + 1, nested);
        return rows.ToArray();
    }

    /// <summary>The registry entry is the repository whose main checkout or remembered checkout is <paramref name="worktree"/>.</summary>
    private static bool Hosts(RecentRepository entry, string worktree) =>
        PathKeys.Same(entry.MainPath, worktree) || PathKeys.Same(entry.CheckoutPath, worktree);

    private Task<IReadOnlyList<RepositoryItem>> ReadRepositoriesAsync(CancellationToken token)
    {
        // Runs on a worker: it works on the snapshot taken on the UI thread when the flyout opened.
        var rows = _registryRows;
        var session = _workspace.Session;
        return Task.Run<IReadOnlyList<RepositoryItem>>(() =>
        {
            var checkedRows = rows.Select(row =>
            {
                token.ThrowIfCancellationRequested();
                if (row.IsSubmodule)
                    return row;
                var item = RepositoryItem.Check(row.Entry, row.IsCurrent);
                item.SetActions(row.Actions.Select(action => action.Command)
                    .Where(command => !item.IsMissing || command.Id != RepositoryCommands.RepositorySettings));
                return item;
            }).ToList();
            // In a submodule: its sibling submodules too, read from the superproject's files.
            if (session?.Superproject is { } superproject &&
                checkedRows.FindIndex(row => row is { IsSubmodule: true, IsCurrent: true }) is var current and >= 0 &&
                session.Git.ListSubmodulesOf(superproject.Worktree) is { Count: > 1 } siblings)
            {
                checkedRows.RemoveAt(current);
                checkedRows.InsertRange(current, siblings.Select(entry =>
                {
                    var isCurrent = entry.Path == superproject.Path;
                    var state = !entry.IsInitialized ? "not initialized"
                        : entry.Head != null && !string.Equals(entry.Head, entry.Recorded, StringComparison.OrdinalIgnoreCase) ? "moved" : null;
                    return RepositoryItem.Submodule(entry.Path, entry.Directory, isCurrent ? session.Location.CommonDirectory : entry.GitDirectory ?? entry.Directory,
                        state, entry.IsInitialized, isCurrent);
                }));
            }
            return checkedRows.ToArray();
        }, token);
    }

    private Task<string> ReadStampAsync(CancellationToken token)
    {
        var session = _workspace.Session ?? throw new InvalidOperationException("No repository is open.");
        return Task.Run(() => RowStamp(session.CheckoutPath, session.Git.ReadRepositoryStamp(session.Location)), token);
    }

    private async Task<IReadOnlyList<WorktreeItem>> ReadWorktreesAsync(CancellationToken token)
    {
        var session = _workspace.Session ?? throw new InvalidOperationException("No repository is open.");
        var trees = (await InventoryAsync(session, token).ConfigureAwait(false)).Worktrees;
        return trees.Select(tree =>
        {
            var item = new WorktreeItem(tree, PathKeys.Same(tree.Path, session.CheckoutPath));
            // R32 rules (MainWindow.Worktrees.cs:12-27), per row: lock and move an unlocked linked worktree, unlock a
            // locked one, delete a linked, unlocked, present one. The main checkout, a bare repository and a missing
            // worktree have no actions.
            var actions = new List<AppCommand>(3);
            if (WorktreeRules.CanUnlock(tree))
                actions.Add(_commands[RepositoryCommands.UnlockWorktree]);
            if (WorktreeRules.CanLock(tree))
                actions.Add(_commands[RepositoryCommands.LockWorktree]);
            if (WorktreeRules.CanMove(tree))
                actions.Add(_commands[RepositoryCommands.MoveWorktree]);
            if (WorktreeRules.CanDelete(tree))
                actions.Add(_commands[RepositoryCommands.DeleteWorktree]);
            item.SetActions(actions);
            return item;
        }).ToArray();
    }

    private async Task<IReadOnlyList<BranchItem>> ReadBranchesAsync(CancellationToken token)
    {
        var session = _workspace.Session ?? throw new InvalidOperationException("No repository is open.");
        var detailsRead = ReadBranchDetailsAsync(session, token);
        var branches = (await InventoryAsync(session, token).ConfigureAwait(false)).Branches;
        var details = await detailsRead.ConfigureAwait(false);
        var current = session.Status.Branch;
        var list = branches.Select(branch =>
        {
            var isCurrent = branch.Name == current;
            var item = new BranchItem(branch, isCurrent, session.CheckoutPath, details.Tracking.GetValueOrDefault(branch.Name));
            if (!isCurrent)
            {
                // Merge needs a current branch; delete only a branch no worktree has checked out (R32).
                var actions = new List<AppCommand>(2);
                if (current != null)
                    actions.Add(_commands[RepositoryCommands.MergeBranch]);
                if (branch.WorktreePath == null)
                    actions.Add(_commands[RepositoryCommands.DeleteBranch]);
                item.SetActions(actions);
            }
            return item;
        }).ToList();
        // An unborn current branch is not listed by for-each-ref: show it first (R32 behaviour).
        if (current != null && !list.Any(item => item.IsCurrent))
            list.Insert(0, new BranchItem(new BranchReference(current, session.CheckoutPath), true, session.CheckoutPath));
        return list;
    }

    private Task AcceptRepositoryAsync(RepositoryItem item)
    {
        // Latest request wins: Open cancels any open still running.
        if (!item.IsCurrent && !item.IsMissing && item.IsEnabled)
            _workspace.Open(item.OpenPath);
        return Task.CompletedTask;
    }

    private Task AcceptWorktreeAsync(WorktreeItem item)
    {
        if (!item.IsCurrent && item.IsEnabled)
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
            Actions?.OpenWithNotice(item.Branch.WorktreePath!, $"{item.Branch.Name} is already checked out in {item.Branch.WorktreePath}.");
            if (Actions == null)
                _workspace.Open(item.Branch.WorktreePath!);
            return;
        }
        var command = _commands[RepositoryCommands.SwitchBranch];
        if (!await command.ExecuteAsync(item).ConfigureAwait(true))
            _operations.ShowNotice(command.IsImplemented ? command.Tooltip : $"Switching branches is {AppCommand.NotAvailable.ToLowerInvariant()}");
    }
}
