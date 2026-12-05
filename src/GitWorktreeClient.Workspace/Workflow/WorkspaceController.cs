using System.Diagnostics;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Workflow;

public enum WorkspaceView { Changes, History }

/// <summary>An open checkout: the Git client, its location and the last status read.</summary>
public sealed record WorkspaceSession(GitRepository Git, RepositoryLocation Location, RepositoryStatus Status,
    string RepositoryName, string WorktreeName, string BranchName);

/// <summary>
/// Opens a checkout and owns the Changes and History workflows. All public members are for the UI thread;
/// Git, disk and comparison work runs on workers and posts results through <see cref="IUiDispatcher"/>.
/// </summary>
public sealed class WorkspaceController : ObservableObject
{
    private readonly IUiDispatcher _ui;
    private readonly IGitDiscovery _discovery;
    private readonly WorkspaceSettings _settings;
    private readonly LatestRequest _open = new();
    private Task<GitRepository?>? _git;
    private WorkspaceSession? _session;
    private WorkspaceView _view = WorkspaceView.Changes;
    private string _statusText = "Ready";
    private string? _error;
    private bool _isOpening;
    private long _activitySince;

    public WorkspaceController(IUiDispatcher ui, IGitDiscovery discovery, ComparisonService? comparisons = null,
        WorkspaceSettings? settings = null)
    {
        _ui = ui;
        _discovery = discovery;
        _settings = settings ?? new WorkspaceSettings();
        Comparisons = comparisons ?? new ComparisonService();
        Changes = new ChangesWorkflow(this, ui, Comparisons);
        History = new HistoryWorkflow(this, ui, Comparisons);
    }

    public ComparisonService Comparisons { get; }
    public ChangesWorkflow Changes { get; }
    public HistoryWorkflow History { get; }

    public WorkspaceSession? Session { get => _session; private set => Set(ref _session, value); }
    public WorkspaceView View { get => _view; private set => Set(ref _view, value); }
    public string StatusText { get => _statusText; private set => Set(ref _statusText, value); }
    public string? Error { get => _error; private set => Set(ref _error, value); }
    public bool IsOpening { get => _isOpening; private set => Set(ref _isOpening, value); }
    /// <summary>Stopwatch timestamp the current activity began, for the 150 ms progress rule.</summary>
    public long ActivitySince => _activitySince;

    /// <summary>Raised on the UI thread once the checkout's lists are applied (the "usable" milestone).</summary>
    public event Action? Opened;

    /// <summary>Starts Git discovery early so it overlaps window creation.</summary>
    public void Prepare()
    {
        _git ??= Task.Run(() => _discovery.FindGit() is { } path ? new GitRepository(path) : null);
    }

    public void Open(string path)
    {
        Prepare();
        var ticket = _open.Begin();
        IsOpening = true;
        Error = null;
        _activitySince = Stopwatch.GetTimestamp();
        StatusText = $"Opening {Path.GetFileName(Path.TrimEndingDirectorySeparator(path))}…";
        var gitTask = _git!;
        _ = Task.Run(async () =>
        {
            try
            {
                var git = await gitTask.ConfigureAwait(false)
                          ?? throw new GitException("Git was not found. Install Git and make sure it is on PATH.", -1);
                Diagnostics.PerfTrace.Phase("git-ready");
                var full = Path.GetFullPath(path);
                var remembered = _settings.ReadRecent().FirstOrDefault(entry =>
                    SamePath(entry.CheckoutPath, full) || SamePath(entry.MainPath, full));
                var location = remembered == null
                    ? await git.OpenAsync(full, ticket.Token).ConfigureAwait(false)
                    : await git.ReopenWorkspaceAsync(full, remembered.CommonDirectory, ticket.Token).ConfigureAwait(false);
                Diagnostics.PerfTrace.Phase(remembered == null ? "repository-opened" : "repository-reopened");
                var status = await git.ReadWorkspaceStatusAsync(location, ticket.Token).ConfigureAwait(false);
                Diagnostics.PerfTrace.Phase("status-read");
                var (unstaged, staged) = ChangesWorkflow.BuildLists(status);
                var main = remembered?.MainPath ?? location.CommandDirectory;
                var session = new WorkspaceSession(git, location, status,
                    Name(remembered?.Alias is { Length: > 0 } alias ? alias : Name(main)),
                    Name(location.CommandDirectory),
                    status.Branch ?? (status.Head is { Length: >= 8 } head ? $"Detached at {head[..8]}" : "No branch"));
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    Session = session;
                    IsOpening = false;
                    StatusText = location.CommandDirectory;
                    History.Reset();
                    Changes.Load(unstaged, staged, selectFirst: _view == WorkspaceView.Changes);
                    if (_view == WorkspaceView.History)
                        History.Enter();
                    Opened?.Invoke();
                });
                if (remembered == null && SamePath(location.CommonDirectory, location.GitDirectory))
                    await _settings.RememberAsync(location, main).ConfigureAwait(false);
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (ex is GitException or IOException or UnauthorizedAccessException or ArgumentException)
            {
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    IsOpening = false;
                    ReportError(ex.Message);
                });
            }
        }, ticket.Token);
    }

    public void SetView(WorkspaceView view)
    {
        if (view == _view)
            return;
        View = view;
        if (view == WorkspaceView.History)
        {
            Changes.Comparison.Suspend("Select a changed file");
            History.Enter();
        }
        else
        {
            History.Leave();
            Changes.Reveal();
        }
    }

    internal void ReportError(string message)
    {
        Error = message.Split('\n')[0];
        StatusText = Error;
    }

    private static string Name(string path) =>
        Path.GetFileName(Path.TrimEndingDirectorySeparator(path)) is { Length: > 0 } name ? name : path;

    private static bool SamePath(string? left, string? right) =>
        left != null && right != null && string.Equals(
            Path.TrimEndingDirectorySeparator(Path.GetFullPath(left)), Path.TrimEndingDirectorySeparator(Path.GetFullPath(right)),
            OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal);
}
