using SimpleGit.Core;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Workflow;

public enum WorkspaceView { Changes, History }

/// <summary>
/// An open checkout: the Git client, its location and the last status read. <paramref name="Superproject"/>: the
/// checkout is a submodule of that superproject (the title shows "platform › web" and the status row "Back to platform").
/// </summary>
public sealed record WorkspaceSession(GitRepository Git, RepositoryLocation Location, RepositoryStatus Status,
    string RepositoryName, string WorktreeName, string BranchName, string MainPath, SuperprojectLink? Superproject = null)
{
    public string CheckoutPath => Location.CommandDirectory;
    public bool IsDetached => Status.Branch == null;
}

/// <summary>
/// Opens a checkout and owns the Changes and History workflows. All public members are for the UI thread;
/// Git, disk and comparison work runs on workers and posts results through <see cref="IUiDispatcher"/>.
/// Opening and refreshing are latest-request-wins and are reported through <see cref="OperationTracker"/>.
/// </summary>
public sealed class WorkspaceController : ObservableObject, IDisposable
{
    private readonly IUiDispatcher _ui;
    private readonly IGitDiscovery _discovery;
    private readonly Task _settingsLoaded;
    private readonly LatestRequest _open = new();
    private readonly LatestRequest _refresh = new();
    private readonly LatestRequest _warmUp = new();
    private readonly List<GitRepository> _retired = [];
    private Task<GitRepository?>? _git;
    private WorkspaceSession? _session;
    private WorkspaceView _view = WorkspaceView.Changes;
    private bool _isOpening;
    private bool _gitMissing;
    private int _generation;
    private Operation? _opening;
    private StartupRead? _startup;

    public WorkspaceController(IUiDispatcher ui, IGitDiscovery discovery, OperationTracker operations, SettingsStore settings,
        Task? settingsLoaded = null, ComparisonService? comparisons = null, TimeProvider? time = null, IFileWatcher? watcher = null)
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
        Stashes = new StashWorkflow(this, ui, Comparisons);
        Watch = new CheckoutWatch(watcher);
        Submodules = new SubmoduleScan(ui) { ChangeSequence = Watch.SequenceUnder };
        Submodules.Changed += OnSubmodulesChanged;
        SubmoduleList = new SubmodulesWorkflow(this, ui);
        // The stash pane and the Submodules list take the same place: the detail follows whichever shows.
        Stashes.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(StashWorkflow.Page))
                SubmoduleList.ViewChanged();
        };
        // Every write the app runs counts as a change, whatever the watcher has delivered yet.
        Operations.StateChanged += () =>
        {
            if (Operations.IsWriting)
                Watch.MarkChanged();
        };
        Settings.Changed += OnSettingsChanged;
    }

    /// <summary>
    /// A changed alias (Repository settings) reaches the repository chip, its tooltip and the window title at once, not
    /// at the next open (QA D12). The other repository settings are live already: the identity through the composer,
    /// remotes through the title bar's re-read, authentication when Git next runs. UI thread (as <see cref="SettingsStore.Update"/>).
    /// </summary>
    private void OnSettingsChanged()
    {
        if (_session is not { } session)
            return;
        var name = CaptionOf(FindRecentByCommonDirectory(session.Location.CommonDirectory)?.Alias, session.MainPath);
        if (name != session.RepositoryName)
            Session = session with { RepositoryName = name };
    }

    public OperationTracker Operations { get; }
    public SettingsStore Settings { get; }
    public TimeProvider Time { get; }
    internal IUiDispatcher Ui => _ui;
    public ComparisonService Comparisons { get; }
    public ChangesWorkflow Changes { get; }
    public HistoryWorkflow History { get; }

    /// <summary>The repository's stashes, shown inside the Changes tab.</summary>
    public StashWorkflow Stashes { get; }

    /// <summary>"Changed inside" of the open checkout's submodules, read after each status (the Changes rows' captions).</summary>
    public SubmoduleScan Submodules { get; }

    /// <summary>The open checkout's submodules as sub-repositories: the Submodules row and list, and a submodule's detail.</summary>
    public SubmodulesWorkflow SubmoduleList { get; }

    /// <summary>The open checkout's file-system change signal (<see cref="RefreshIfChanged"/>).</summary>
    public CheckoutWatch Watch { get; }

    /// <summary>Activation refreshes that found nothing changed and read nothing (tests, self-checks).</summary>
    public int RefreshesSkipped { get; private set; }

    /// <summary>
    /// The comparison the user sees: History's, the open stash's (the stash pane covers the Changes lists), or the
    /// Changes comparison.
    /// </summary>
    public ComparisonWorkflow ActiveComparison =>
        _view == WorkspaceView.History ? History.Comparison : Stashes.IsOpen ? Stashes.Comparison : Changes.Comparison;

    public WorkspaceSession? Session
    {
        get => _session;
        private set { if (Set(ref _session, value)) Raise(nameof(HasSession)); }
    }

    public bool HasSession => _session != null;
    public WorkspaceView View { get => _view; private set => Set(ref _view, value); }
    public bool IsOpening { get => _isOpening; private set => Set(ref _isOpening, value); }

    /// <summary>Discovery found no Git (the Welcome view says so and where to get it). UI thread.</summary>
    public bool GitMissing { get => _gitMissing; private set => Set(ref _gitMissing, value); }

    /// <summary>Changes on every open and refresh; part of the selectors' repository stamp.</summary>
    public int Generation => Volatile.Read(ref _generation);

    /// <summary>Raised on the UI thread once the checkout's lists are applied (the "usable" milestone).</summary>
    public event Action? Opened;

    /// <summary>Raised on the UI thread after a refresh applied a new status.</summary>
    public event Action? Refreshed;

    /// <summary>
    /// The first open adopts <paramref name="startup"/> (started from <c>Main</c>) when it opens the same checkout, and
    /// its Git client is the one this workspace uses. Call before <see cref="Prepare"/>.
    /// </summary>
    public void UseStartupRead(StartupRead startup)
    {
        if (_git == null)
            _startup = startup;
    }

    /// <summary>
    /// Starts Git discovery early so it overlaps window creation. When the last discovery found no Git, it looks again,
    /// so a Git installed while the app runs is found by the next action (or Check again) without a restart.
    /// </summary>
    public void Prepare()
    {
        if (_git is { IsCompletedSuccessfully: true, Result: null })
        {
            _git = null;
            _startup = null;
        }
        if (_git != null)
            return;
        if (_startup is { } startup)
        {
            _git = Track(startup.Git);
            // The startup read ran discovery: record its answer where Settings shows the Git in use.
            if (_discovery is SavedGitDiscovery saved)
                _ = startup.Git.ContinueWith(task =>
                {
                    if (task.IsCompletedSuccessfully && task.Result is { } git && saved.Current == null)
                        saved.Use(git.ExecutablePath);
                }, TaskScheduler.Default);
            return;
        }
        _git = Track(Task.Run(() => _discovery.FindGit() is { } path ? new GitRepository(path) : null));
    }

    /// <summary>Updates <see cref="GitMissing"/> when <paramref name="git"/> finishes and is still the current discovery.</summary>
    private Task<GitRepository?> Track(Task<GitRepository?> git)
    {
        _ = git.ContinueWith(task => _ui.Post(() =>
        {
            if (ReferenceEquals(task, _git))
                GitMissing = task is { IsCompletedSuccessfully: true, Result: null };
        }), TaskScheduler.Default);
        return git;
    }

    /// <summary>
    /// Settings chose another Git executable: later reads use it, and the open checkout is reopened with it (R32
    /// recreated its Git instance on Save). Null goes back to discovery.
    /// </summary>
    public void UseGit(string? path)
    {
        // The previous instance stops its helpers once nothing uses it (after the reopen, or now without a checkout).
        if (_git is { } previous)
            _ = previous.ContinueWith(task =>
            {
                if (task.IsCompletedSuccessfully && task.Result is { } old)
                    _ui.Post(() => Retire(old));
            }, TaskScheduler.Default);
        _git = Track(Task.Run(() => (path ?? _discovery.FindGit()) is { } found ? new GitRepository(found) : null));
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
                          ?? throw new GitException(GitRequirement.NotFound(OsInfo.Current), -1);
                Diagnostics.PerfTrace.Phase("git-ready");
                var full = Path.GetFullPath(path);
                await _settingsLoaded.ConfigureAwait(false);
                RecentRepository? remembered;
                RepositoryLocation location;
                RepositoryStatus status;
                // The first open reuses the read Main started for the same checkout (StartupRead).
                if (_startup is { } startup && await startup.TakeAsync(full, git, ticket.Token).ConfigureAwait(false) is { } early)
                {
                    (remembered, location, status) = (early.Remembered, early.Location, early.Status);
                    Diagnostics.PerfTrace.Phase("status-read");
                }
                else
                {
                    remembered = FindRecent(full);
                    location = remembered == null
                        ? await git.OpenAsync(full, ticket.Token).ConfigureAwait(false)
                        : await git.ReopenWorkspaceAsync(full, remembered.CommonDirectory, ticket.Token).ConfigureAwait(false);
                    Diagnostics.PerfTrace.Phase(remembered == null ? "repository-opened" : "repository-reopened");
                    // The watcher starts while the status is read, so the submodule answers can record its counts.
                    Watch.Watch(location);
                    status = await git.ReadWorkspaceStatusAsync(location, ticket.Token).ConfigureAwait(false);
                    Diagnostics.PerfTrace.Phase("status-read");
                }
                Watch.Watch(location);
                var (unstaged, staged) = ChangesWorkflow.BuildLists(status);
                var (entries, submodules) = ListSubmodules(git, location, status);
                // A submodule's checkout names its superproject (files only), for the title and the way back.
                var superproject = location.WorktreePath is { } tree ? git.FindSuperproject(tree) : null;
                // Start the auto-selected file's comparison now, so it reads while the UI thread lays out the lists.
                if (_view == WorkspaceView.Changes &&
                    ChangesWorkflow.RequestFor(unstaged.FirstOrDefault() ?? staged.FirstOrDefault(), location) is { } first)
                    Changes.Comparison.Prefetch(git, location, first, status.Head, ticket.Token);
                // A linked worktree of a registered repository takes the repository's caption and main path (R32
                // registered linked worktrees after its inventory read); otherwise the main checkout is the folder
                // holding the common .git directory.
                var registered = superproject == null ? remembered ?? FindRecentByCommonDirectory(location.CommonDirectory) : null;
                // A submodule's Git directory is under the superproject's .git/modules: its own folder is its main path.
                var main = superproject != null ? location.WorktreePath! : registered?.MainPath ?? MainPathOf(location);
                var session = CreateSession(git, location, status, main, registered?.Alias, superproject);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    Interlocked.Increment(ref _generation);
                    var previous = _session;
                    Session = session;
                    Release(previous, session);
                    IsOpening = false;
                    _opening = null;
                    operation.Complete();
                    History.Reset();
                    Stashes.Opened(session);
                    SubmoduleList.Apply(session, entries);
                    if (Submodules.ChangedInsideFor(location) is { Count: > 0 } inside)
                        (unstaged, staged) = ChangesWorkflow.BuildLists(status, inside, Submodules.InsideCountsFor(location));
                    Changes.Load(unstaged, staged, selectFirst: _view == WorkspaceView.Changes, replaced: true);
                    // Started on the worker already; a newer open may have watched another checkout meanwhile.
                    Watch.Watch(location);
                    _baseline = null;
                    Submodules.Scan(session, force: true, submodules);
                    if (_view == WorkspaceView.History)
                        History.Enter();
                    Opened?.Invoke();
                    // A submodule is listed under its superproject, not as a repository of its own.
                    if (superproject == null)
                        Settings.RememberRecent(location, main);
                    WarmUp(session);
                    // After the lists: the stash row is not on the path to the first usable frame.
                    Stashes.Read(session);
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
        // F5 reads what can change without a commit ID changing (a push, a new branch in a submodule) again.
        if (!background)
            SubmoduleList.Forget();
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
                // What the read starts from: an unchanged signal and stamps later mean this status is still Git's answer.
                var sequence = Watch.Sequence;
                var watching = Watch.IsWatching(session.Location);
                var before = watching ? Baseline.Read(session.Git, session.Location, sequence) : null;
                var status = await session.Git.ReadWorkspaceStatusAsync(session.Location, ticket.Token).ConfigureAwait(false);
                // Kept only when nothing moved during the read: a stamp that changed meanwhile (another Git process, or Git
                // rewriting the index while it read) leaves the next activation to read again.
                var baseline = before != null && before == Baseline.Read(session.Git, session.Location, sequence) ? before : null;
                var (unstaged, staged) = ChangesWorkflow.BuildLists(status);
                var (entries, submodules) = ListSubmodules(session.Git, session.Location, status);
                var next = CreateSession(session.Git, session.Location, status, session.MainPath,
                    session.RepositoryName == Name(session.MainPath) ? null : session.RepositoryName, session.Superproject);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent || !ReferenceEquals(_session, session))
                    {
                        operation.Complete();
                        return;
                    }
                    Session = next;
                    _baseline = baseline;
                    operation.Complete();
                    SubmoduleList.Apply(next, entries);
                    if (Submodules.ChangedInsideFor(next.Location) is { Count: > 0 } inside)
                        (unstaged, staged) = ChangesWorkflow.BuildLists(status, inside, Submodules.InsideCountsFor(next.Location));
                    Changes.Load(unstaged, staged, selectFirst: _view == WorkspaceView.Changes, replaced: false);
                    // F5 reads every submodule again; an automatic refresh reads only those that may have changed.
                    Submodules.Scan(next, force: !background, submodules);
                    if (_view == WorkspaceView.History)
                        History.Enter();
                    Refreshed?.Invoke();
                    // Stashes belong to the repository: a stash made in another worktree or a terminal shows after a refresh.
                    Stashes.Read(next);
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

    /// <summary>
    /// The state a status read started from: the watcher's sequence, the repository stamp (HEAD, index, references,
    /// configuration, worktrees, FETCH_HEAD) and the stash stamp. Record equality compares them all.
    /// </summary>
    private sealed record Baseline(string GitDirectory, long Sequence, GitRepositoryStamp Stamp, string Stash)
    {
        public static Baseline Read(GitRepository git, RepositoryLocation location, long sequence) =>
            new(location.GitDirectory, sequence, git.ReadRepositoryStamp(location), git.ReadStashStamp(location));
    }

    private Baseline? _baseline;
    private readonly LatestRequest _check = new();

    /// <summary>
    /// The window was activated again: refreshes as <see cref="Refresh"/> does in the background, unless nothing changed
    /// since the last status read. Nothing changed when the checkout was watched all along, the watcher saw no event
    /// (and lost none), the app wrote nothing, and the repository and stash stamps are the ones that read started from;
    /// then no Git process starts. The stamps are read on a worker (file system only). F5 always reads.
    /// </summary>
    public void RefreshIfChanged()
    {
        if (_session is not { } session || _isOpening)
            return;
        if (_baseline is not { } baseline || !PathKeys.Same(baseline.GitDirectory, session.Location.GitDirectory) ||
            !Watch.IsWatching(session.Location) || Watch.Sequence != baseline.Sequence)
        {
            Refresh(background: true);
            return;
        }
        var ticket = _check.Begin();
        var refreshes = _refresh.Generation;
        _ = Task.Run(() =>
        {
            bool unchanged;
            try { unchanged = Baseline.Read(session.Git, session.Location, baseline.Sequence) == baseline && Watch.Sequence == baseline.Sequence; }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { unchanged = false; }
            _ui.Post(() =>
            {
                // Something else refreshed meanwhile (F5, a write), or the checkout changed: nothing to add.
                if (!ticket.IsCurrent || !ReferenceEquals(_session, session) || _refresh.Generation != refreshes)
                    return;
                if (unchanged)
                    RefreshesSkipped++;
                else
                    Refresh(background: true);
            });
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
        Stashes.Reset();
        Submodules.Reset();
        SubmoduleList.Reset();
        Watch.Stop();
        _baseline = null;
        var closed = _session;
        Session = null;
        Release(closed, null);
        Changes.Load([], [], selectFirst: false, replaced: true);
        Changes.ShowWelcomeState();
    }

    /// <summary>
    /// The checkout's submodules (worker thread; files only, no Git process): every one the index records, for the
    /// Submodules row and list, and the initialized ones whose content the status left out, for the "changed inside" scan.
    /// </summary>
    private static (IReadOnlyList<SubmoduleEntry> Entries, IReadOnlyList<SubmoduleCheckout> Scan) ListSubmodules(GitRepository git,
        RepositoryLocation location, RepositoryStatus status)
    {
        IReadOnlyList<SubmoduleEntry> entries;
        try { entries = git.ListSubmodules(location) ?? []; }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException) { entries = []; }
        var scan = status.SubmoduleContent ? [] : entries.Select(entry => entry.Checkout).OfType<SubmoduleCheckout>().ToArray();
        return (entries, scan);
    }

    /// <summary>Submodule answers arrived: the lists show them (the status itself is unchanged).</summary>
    private void OnSubmodulesChanged()
    {
        if (_session is not { } session || _isOpening)
            return;
        SubmoduleList.InsideChanged();
        var (unstaged, staged) = ChangesWorkflow.BuildLists(session.Status, Submodules.ChangedInsideFor(session.Location),
            Submodules.InsideCountsFor(session.Location));
        Changes.Load(unstaged, staged, selectFirst: _view == WorkspaceView.Changes, replaced: false, captionsOnly: true);
    }

    // ------------------------------------------------------------------ Core lifetime

    /// <summary>
    /// After a checkout opens: at idle, Core starts the History helpers (<see cref="GitRepository.WarmUpAsync"/>) so the
    /// first History selection is cheap. Optional and idempotent; a newer open cancels it.
    /// </summary>
    private void WarmUp(WorkspaceSession session)
    {
        var ticket = _warmUp.Begin();
        _ = Task.Run(async () =>
        {
            try
            {
                await Task.Delay(TimeSpan.FromSeconds(1.5), Time, ticket.Token).ConfigureAwait(false);
                await session.Git.WarmUpAsync(session.Location, ticket.Token).ConfigureAwait(false);
            }
            catch (Exception ex) when (ex is OperationCanceledException || OperationTracker.IsReportable(ex)) { }
        }, ticket.Token);
    }

    /// <summary>
    /// The UI left <paramref name="previous"/>: when <paramref name="next"/> is another repository (or nothing), Core
    /// stops that repository's helpers and closes its handles (<see cref="GitRepository.CloseRepository"/>); another
    /// worktree of the same repository keeps them. A Git instance replaced in Settings is disposed. Off the UI thread.
    /// </summary>
    private void Release(WorkspaceSession? previous, WorkspaceSession? next)
    {
        if (previous == null)
            return;
        if (next != null && ReferenceEquals(previous.Git, next.Git) &&
            PathKeys.Same(previous.Location.CommonDirectory, next.Location.CommonDirectory))
            return;
        if (next == null || ReferenceEquals(previous.Git, next.Git))
            _ = Task.Run(() => previous.Git.CloseRepository(previous.Location));
        DisposeRetired(next?.Git);
    }

    /// <summary>A Git instance replaced in Settings: disposed now unless the open checkout still uses it.</summary>
    private void Retire(GitRepository old)
    {
        if (!_retired.Contains(old))
            _retired.Add(old);
        DisposeRetired(_session?.Git);
    }

    private void DisposeRetired(GitRepository? inUse)
    {
        foreach (var old in _retired.Where(git => !ReferenceEquals(git, inUse)).ToArray())
        {
            _retired.Remove(old);
            _ = Task.Run(old.Dispose);
        }
    }

    /// <summary>The app exits: pending work is cancelled and every Git instance stops its helpers and closes its handles.</summary>
    public void Dispose()
    {
        _open.Cancel();
        _refresh.Cancel();
        _warmUp.Cancel();
        _check.Cancel();
        Submodules.Reset();
        SubmoduleList.Reset();
        Watch.Dispose();
        var instances = _retired.ToList();
        _retired.Clear();
        if (_git is { IsCompletedSuccessfully: true, Result: { } current })
            instances.Add(current);
        if (_session?.Git is { } open)
            instances.Add(open);
        foreach (var git in instances.Distinct())
            git.Dispose();
    }

    public void SetView(WorkspaceView view)
    {
        // A bare repository has no working files, so no Changes view (PARITY §1).
        if (view == _view || view == WorkspaceView.Changes && Session is { Location.IsBare: true })
            return;
        View = view;
        SubmoduleList.ViewChanged();
        if (view == WorkspaceView.History)
        {
            Changes.Comparison.Suspend(ChangesWorkflow.ComparisonPlaceholder);
            Stashes.Comparison.Suspend(StashWorkflow.FilePlaceholder);
            History.Enter();
        }
        else
        {
            History.Leave();
            if (Stashes.IsOpen)
                Stashes.Reveal();
            else
                Changes.Reveal();
        }
    }

    private RecentRepository? FindRecent(string full) => FindRecent(Settings, full);

    internal static RecentRepository? FindRecent(SettingsStore settings, string full)
    {
        try
        {
            return settings.Current.Recent.ToArray().FirstOrDefault(entry =>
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
        string main, string? alias, SuperprojectLink? superproject = null) =>
        new(git, location, status,
            CaptionOf(alias, main),
            Name(location.CommandDirectory),
            status.Branch ?? (status.Head is { Length: >= 8 } head ? $"Detached at {head[..8]}" : "No branch"),
            main, superproject);

    /// <summary>A repository's caption: its alias if set, else the main checkout's folder name (PARITY §1).</summary>
    private static string CaptionOf(string? alias, string main) => alias is { Length: > 0 } ? alias : Name(main);

    internal static string Name(string path) =>
        Path.GetFileName(Path.TrimEndingDirectorySeparator(path)) is { Length: > 0 } name ? name : path;
}
