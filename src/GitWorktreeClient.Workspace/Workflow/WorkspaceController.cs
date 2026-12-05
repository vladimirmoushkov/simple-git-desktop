using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Workflow;

public enum WorkspaceView { Changes, History }

/// <summary>An open checkout: the Git client, its location and the last status read.</summary>
public sealed record WorkspaceSession(GitRepository Git, RepositoryLocation Location, RepositoryStatus Status,
    string RepositoryName, string WorktreeName, string BranchName, string MainPath)
{
    public string CheckoutPath => Location.CommandDirectory;
    public bool IsDetached => Status.Branch == null;
}

/// <summary>
/// Opens a checkout and owns the Changes and History workflows. All public members are for the UI thread;
/// Git, disk and comparison work runs on workers and posts results through <see cref="IUiDispatcher"/>.
/// Opening and refreshing are latest-request-wins and are reported through <see cref="OperationTracker"/>.
/// </summary>
public sealed class WorkspaceController : ObservableObject
{
    private readonly IUiDispatcher _ui;
    private readonly IGitDiscovery _discovery;
    private readonly Task _settingsLoaded;
    private readonly LatestRequest _open = new();
    private readonly LatestRequest _refresh = new();
    private Task<GitRepository?>? _git;
    private WorkspaceSession? _session;
    private WorkspaceView _view = WorkspaceView.Changes;
    private bool _isOpening;
    private int _generation;
    private Operation? _opening;

    public WorkspaceController(IUiDispatcher ui, IGitDiscovery discovery, OperationTracker operations, SettingsStore settings,
        Task? settingsLoaded = null, ComparisonService? comparisons = null, TimeProvider? time = null)
    {
        _ui = ui;
        _discovery = discovery;
        Operations = operations;
        Settings = settings;
        Time = time ?? TimeProvider.System;
        _settingsLoaded = settingsLoaded ?? Task.CompletedTask;
        Comparisons = comparisons ?? new ComparisonService();
        Changes = new ChangesWorkflow(this, ui, Comparisons);
        History = new HistoryWorkflow(this, ui, Comparisons);
    }

    public OperationTracker Operations { get; }
    public SettingsStore Settings { get; }
    public TimeProvider Time { get; }
    internal IUiDispatcher Ui => _ui;
    public ComparisonService Comparisons { get; }
    public ChangesWorkflow Changes { get; }
    public HistoryWorkflow History { get; }

    public WorkspaceSession? Session
    {
        get => _session;
        private set { if (Set(ref _session, value)) Raise(nameof(HasSession)); }
    }

    public bool HasSession => _session != null;
    public WorkspaceView View { get => _view; private set => Set(ref _view, value); }
    public bool IsOpening { get => _isOpening; private set => Set(ref _isOpening, value); }

    /// <summary>Changes on every open and refresh; part of the selectors' repository stamp.</summary>
    public int Generation => Volatile.Read(ref _generation);

    /// <summary>Raised on the UI thread once the checkout's lists are applied (the "usable" milestone).</summary>
    public event Action? Opened;

    /// <summary>Raised on the UI thread after a refresh applied a new status.</summary>
    public event Action? Refreshed;

    /// <summary>Starts Git discovery early so it overlaps window creation.</summary>
    public void Prepare()
    {
        _git ??= Task.Run(() => _discovery.FindGit() is { } path ? new GitRepository(path) : null);
    }

    /// <summary>
    /// Settings chose another Git executable: later reads use it, and the open checkout is reopened with it (R32
    /// recreated its Git instance on Save). Null goes back to discovery.
    /// </summary>
    public void UseGit(string? path)
    {
        _git = Task.Run(() => (path ?? _discovery.FindGit()) is { } found ? new GitRepository(found) : null);
        if (_session is { } session && !_isOpening)
            Open(session.CheckoutPath);
    }

    /// <summary>Opens a checkout (latest request wins). Cancel in the status row stops it.</summary>
    public void Open(string path)
    {
        Prepare();
        var ticket = _open.Begin();
        _refresh.Cancel();
        IsOpening = true;
        _opening?.Complete();
        var operation = _opening = Operations.Start($"Opening {Name(path)}…", OperationOptions.Read);
        operation.Token.Register(() => _ui.Post(() =>
        {
            if (!ticket.IsCurrent)
                return;
            _open.Cancel();
            IsOpening = false;
            _opening = null;
            operation.Cancelled();
            if (_session == null)
                Changes.ShowWelcomeState();
        }));
        if (_session == null)
            Changes.ShowOpeningState();
        var gitTask = _git!;
        _ = Task.Run(async () =>
        {
            try
            {
                var git = await gitTask.ConfigureAwait(false)
                          ?? throw new GitException("Git was not found. Install Git and make sure it is on PATH.", -1);
                Diagnostics.PerfTrace.Phase("git-ready");
                var full = Path.GetFullPath(path);
                await _settingsLoaded.ConfigureAwait(false);
                var remembered = FindRecent(full);
                var location = remembered == null
                    ? await git.OpenAsync(full, ticket.Token).ConfigureAwait(false)
                    : await git.ReopenWorkspaceAsync(full, remembered.CommonDirectory, ticket.Token).ConfigureAwait(false);
                Diagnostics.PerfTrace.Phase(remembered == null ? "repository-opened" : "repository-reopened");
                var status = await git.ReadWorkspaceStatusAsync(location, ticket.Token).ConfigureAwait(false);
                Diagnostics.PerfTrace.Phase("status-read");
                var (unstaged, staged) = ChangesWorkflow.BuildLists(status);
                // Start the auto-selected file's comparison now, so it reads while the UI thread lays out the lists.
                if (_view == WorkspaceView.Changes &&
                    ChangesWorkflow.RequestFor(unstaged.FirstOrDefault() ?? staged.FirstOrDefault(), location) is { } first)
                    Changes.Comparison.Prefetch(git, location, first, status.Head, ticket.Token);
                // A linked worktree of a registered repository takes the repository's caption and main path (R32
                // registered linked worktrees after its inventory read); otherwise the main checkout is the folder
                // holding the common .git directory.
                var registered = remembered ?? FindRecentByCommonDirectory(location.CommonDirectory);
                var main = registered?.MainPath ?? MainPathOf(location);
                var session = CreateSession(git, location, status, main, registered?.Alias);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    Interlocked.Increment(ref _generation);
                    Session = session;
                    IsOpening = false;
                    _opening = null;
                    operation.Complete();
                    History.Reset();
                    Changes.Load(unstaged, staged, selectFirst: _view == WorkspaceView.Changes, replaced: true);
                    if (_view == WorkspaceView.History)
                        History.Enter();
                    Opened?.Invoke();
                    Settings.RememberRecent(location, main);
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (OperationTracker.IsReportable(ex))
            {
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    IsOpening = false;
                    _opening = null;
                    operation.Fail(ex);
                    if (_session == null)
                        Changes.ShowWelcomeState();
                });
            }
        }, ticket.Token);
    }

    /// <summary>
    /// Re-reads the status of the open checkout (F5, after writes, or automatically with <paramref name="background"/>)
    /// and applies it keeping the selection and the shown comparison when unchanged.
    /// </summary>
    public void Refresh(bool background = false)
    {
        if (_session is not { } session || _isOpening)
            return;
        var ticket = _refresh.Begin();
        Interlocked.Increment(ref _generation);
        var operation = Operations.Start("Refreshing changes…", background ? OperationOptions.BackgroundRead : OperationOptions.Read);
        operation.Token.Register(() => _ui.Post(() =>
        {
            if (!ticket.IsCurrent)
                return;
            _refresh.Cancel();
            operation.Cancelled();
        }));
        _ = Task.Run(async () =>
        {
            try
            {
                var status = await session.Git.ReadWorkspaceStatusAsync(session.Location, ticket.Token).ConfigureAwait(false);
                var (unstaged, staged) = ChangesWorkflow.BuildLists(status);
                var next = CreateSession(session.Git, session.Location, status, session.MainPath,
                    session.RepositoryName == Name(session.MainPath) ? null : session.RepositoryName);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent || !ReferenceEquals(_session, session))
                    {
                        operation.Complete();
                        return;
                    }
                    Session = next;
                    operation.Complete();
                    Changes.Load(unstaged, staged, selectFirst: _view == WorkspaceView.Changes, replaced: false);
                    if (_view == WorkspaceView.History)
                        History.Enter();
                    Refreshed?.Invoke();
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (OperationTracker.IsReportable(ex))
            {
                _ui.Post(() =>
                {
                    if (ticket.IsCurrent)
                        operation.Fail(ex);
                    else
                        operation.Complete();
                });
            }
        }, ticket.Token);
    }

    /// <summary>The Git client for work that has no checkout yet (clone, initialize); null when Git was not found.</summary>
    internal Task<GitRepository?> GetGitAsync()
    {
        Prepare();
        return _git!;
    }

    /// <summary>
    /// Closes the open checkout and returns to the welcome state (the repository was removed from the list): pending
    /// opens and refreshes are cancelled and the lists, history and comparisons are cleared.
    /// </summary>
    public void Close()
    {
        _open.Cancel();
        _refresh.Cancel();
        if (_opening is { } opening)
        {
            _opening = null;
            opening.Complete();
        }
        IsOpening = false;
        if (_session == null)
            return;
        Interlocked.Increment(ref _generation);
        History.Reset();
        Session = null;
        Changes.Load([], [], selectFirst: false, replaced: true);
        Changes.ShowWelcomeState();
    }

    public void SetView(WorkspaceView view)
    {
        if (view == _view)
            return;
        View = view;
        if (view == WorkspaceView.History)
        {
            Changes.Comparison.Suspend(ChangesWorkflow.ComparisonPlaceholder);
            History.Enter();
        }
        else
        {
            History.Leave();
            Changes.Reveal();
        }
    }

    private RecentRepository? FindRecent(string full)
    {
        try
        {
            return Settings.Current.Recent.ToArray().FirstOrDefault(entry =>
                PathKeys.Same(entry.CheckoutPath, full) || PathKeys.Same(entry.MainPath, full));
        }
        catch (InvalidOperationException)
        {
            return null;
        }
    }

    private RecentRepository? FindRecentByCommonDirectory(string commonDirectory)
    {
        try
        {
            return Settings.Current.Recent.ToArray().FirstOrDefault(entry => PathKeys.Same(entry.CommonDirectory, commonDirectory));
        }
        catch (InvalidOperationException)
        {
            return null;
        }
    }

    /// <summary>The main checkout (Git's first worktree): the folder holding <c>.git</c>, or the bare repository itself.</summary>
    internal static string MainPathOf(RepositoryLocation location)
    {
        var common = Path.TrimEndingDirectorySeparator(location.CommonDirectory);
        return string.Equals(Path.GetFileName(common), ".git", StringComparison.OrdinalIgnoreCase)
            ? Path.GetDirectoryName(common) ?? location.CommandDirectory
            : common;
    }

    private static WorkspaceSession CreateSession(GitRepository git, RepositoryLocation location, RepositoryStatus status,
        string main, string? alias) =>
        new(git, location, status,
            alias is { Length: > 0 } ? alias : Name(main),
            Name(location.CommandDirectory),
            status.Branch ?? (status.Head is { Length: >= 8 } head ? $"Detached at {head[..8]}" : "No branch"),
            main);

    internal static string Name(string path) =>
        Path.GetFileName(Path.TrimEndingDirectorySeparator(path)) is { Length: > 0 } name ? name : path;
}
