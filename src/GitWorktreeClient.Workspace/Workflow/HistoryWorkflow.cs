using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Caching;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>A completed History page with its commit rows, cached by tip commit.</summary>
public sealed record HistoryPage(string Tip, int Number, IReadOnlyList<CommitItem> Commits, bool HasNext);

/// <summary>
/// History: first page of commits, selected commit, its changed files and the selected file's comparison.
/// Leaving and returning reuses the completed page, file list and comparison. UI thread.
/// </summary>
public sealed class HistoryWorkflow : ObservableObject
{
    public const int PageSize = 200;
    private readonly WorkspaceController _owner;
    private readonly IUiDispatcher _ui;
    private readonly LatestRequest _commitsRead = new();
    private readonly LatestRequest _filesRead = new();
    private readonly LruCache<string, HistoryPage> _pages = new(8);
    private readonly LruCache<(string Commit, string? Parent), FileItem[]> _files = new(64, 64L * 1024 * 1024,
        files => files.Length * 256L);
    private PagedStream<Commit>? _stream;
    private string? _streamTip;
    private HistoryPage? _page;
    private IReadOnlyList<CommitItem> _commits = [];
    private CommitItem? _selectedCommit;
    private IReadOnlyList<FileItem> _fileItems = [];
    private FileItem? _selectedFile;
    private bool _isLoadingCommits;
    private bool _isLoadingFiles;
    private string _summary = "Commits at the selected checkout";
    private string _filesSummary = "";

    internal HistoryWorkflow(WorkspaceController owner, IUiDispatcher ui, ComparisonService service)
    {
        _owner = owner;
        _ui = ui;
        Comparison = new ComparisonWorkflow(ui, service, "Select a file from this commit", owner.Time);
        CommitsState = new ViewState(ui, owner.Time);
        FilesState = new ViewState(ui, owner.Time);
    }

    /// <summary>Loading, empty and error message for the commit list.</summary>
    public ViewState CommitsState { get; }

    /// <summary>Loading, empty and error message for the changed-files list.</summary>
    public ViewState FilesState { get; }

    private Operation? _commitsOperation;
    private Operation? _filesOperation;
    private string _fileFilter = "";

    /// <summary>Filters the changed files by path (case-insensitive substring).</summary>
    public string FileFilter
    {
        get => _fileFilter;
        set
        {
            if (Set(ref _fileFilter, value ?? ""))
                ApplyFileFilter();
        }
    }

    /// <summary>The changed files shown (filtered).</summary>
    public IReadOnlyList<FileItem> VisibleFiles { get => _visibleFiles; private set => Set(ref _visibleFiles, value); }
    private IReadOnlyList<FileItem> _visibleFiles = [];

    private void ApplyFileFilter()
    {
        var filter = _fileFilter.Trim();
        VisibleFiles = filter.Length == 0 ? _fileItems
            : _fileItems.Where(file => file.Path.Contains(filter, StringComparison.OrdinalIgnoreCase)).ToArray();
        if (_fileItems.Count > 0 && _visibleFiles.Count == 0)
            FilesState.ShowEmpty($"No changed file matches “{filter}”");
        else if (_fileItems.Count > 0)
            FilesState.ShowContent();
    }

    private void EndCommitsOperation(bool cancelled = false)
    {
        var operation = _commitsOperation;
        _commitsOperation = null;
        if (cancelled) operation?.Cancelled(); else operation?.Complete();
    }

    private void EndFilesOperation(bool cancelled = false)
    {
        var operation = _filesOperation;
        _filesOperation = null;
        if (cancelled) operation?.Cancelled(); else operation?.Complete();
    }

    public ComparisonWorkflow Comparison { get; }
    public IReadOnlyList<CommitItem> Commits { get => _commits; private set => Set(ref _commits, value); }
    public CommitItem? SelectedCommit { get => _selectedCommit; private set => Set(ref _selectedCommit, value); }
    public IReadOnlyList<FileItem> Files
    {
        get => _fileItems;
        private set
        {
            if (Set(ref _fileItems, value))
                ApplyFileFilter();
        }
    }
    public FileItem? SelectedFile { get => _selectedFile; private set => Set(ref _selectedFile, value); }
    public bool IsLoadingCommits { get => _isLoadingCommits; private set => Set(ref _isLoadingCommits, value); }
    public bool IsLoadingFiles { get => _isLoadingFiles; private set => Set(ref _isLoadingFiles, value); }
    public string Summary { get => _summary; private set => Set(ref _summary, value); }
    public string FilesSummary { get => _filesSummary; private set => Set(ref _filesSummary, value); }
    public HistoryPage? Page => _page;

    /// <summary>Raised when the first commit rows of a read are applied (the bench's "first row" milestone).</summary>
    public event Action? CommitsApplied;
    public event Action? FilesApplied;

    internal void Reset()
    {
        _commitsRead.Cancel();
        _filesRead.Cancel();
        var stream = _stream;
        _stream = null;
        _streamTip = null;
        if (stream != null)
            _ = stream.DisposeAsync().AsTask();
        _page = null;
        _pages.Clear();
        Commits = [];
        SelectedCommit = null;
        Files = [];
        SelectedFile = null;
        IsLoadingCommits = IsLoadingFiles = false;
        Summary = "Commits at the selected checkout";
        FilesSummary = "";
        EndCommitsOperation();
        EndFilesOperation();
        CommitsState.ShowContent();
        FilesState.ShowContent();
        Comparison.Clear("Select a file from this commit");
    }

    /// <summary>The History view became visible.</summary>
    public void Enter()
    {
        if (_owner.Session is not { } session)
            return;
        var tip = session.Status.Head;
        if (tip == null)
        {
            Summary = "This checkout has no commits";
            CommitsState.ShowEmpty("This checkout has no commits");
            return;
        }

        if (_page is { } shown && shown.Tip == tip && !IsLoadingCommits)
        {
            // Unchanged History: keep rows, selection and the completed comparison.
            if (_selectedFile != null)
                ShowFile(_selectedFile);
            else if (_selectedCommit != null && _fileItems.Count == 0 && !IsLoadingFiles)
                LoadFiles(_selectedCommit, selectFirst: true);
            return;
        }

        if (_pages.TryGet(tip, out var cached))
        {
            ApplyPage(cached, selectFirst: true);
            return;
        }
        ReadFirstPage(session, tip);
    }

    /// <summary>The History view was hidden: unfinished reads are cancelled, completed results stay.</summary>
    public void Leave()
    {
        if (IsLoadingCommits)
        {
            _commitsRead.Cancel();
            IsLoadingCommits = false;
            _page = null;
            Commits = [];
            SelectedCommit = null;
            Files = [];
            SelectedFile = null;
            Summary = "Commits at the selected checkout";
            CommitsState.ShowContent();
            EndCommitsOperation();
        }
        if (IsLoadingFiles)
        {
            _filesRead.Cancel();
            IsLoadingFiles = false;
            Files = [];
            SelectedFile = null;
            FilesSummary = "";
            FilesState.ShowContent();
            EndFilesOperation();
        }
        Comparison.Suspend("Select a file from this commit");
    }

    private void ReadFirstPage(WorkspaceSession session, string tip)
    {
        var ticket = _commitsRead.Begin();
        IsLoadingCommits = true;
        Summary = "Reading commits…";
        Commits = [];
        SelectedCommit = null;
        Files = [];
        SelectedFile = null;
        if (_stream != null && _streamTip != tip)
        {
            _ = _stream.DisposeAsync().AsTask();
            _stream = null;
        }
        var stream = _stream ??= session.Git.OpenHistory(session.Location, tip, PageSize);
        _streamTip = tip;
        var partialApplied = 0;
        CommitsState.ShowLoading("Reading commits…");
        EndCommitsOperation();
        var operation = _commitsOperation = _owner.Operations.Start("Reading commits…", OperationOptions.BackgroundRead);
        operation.Token.Register(() => _ui.Post(() =>
        {
            if (!ticket.IsCurrent || !ReferenceEquals(_commitsOperation, operation))
                return;
            _commitsRead.Cancel();
            IsLoadingCommits = false;
            _page = null;
            Summary = "Reading commits was cancelled";
            CommitsState.ShowEmpty("Reading commits was cancelled", "Try again", new RelayCommand(Enter));
            EndCommitsOperation(cancelled: true);
        }));
        _ = Task.Run(async () =>
        {
            try
            {
                var now = DateTimeOffset.Now;
                var page = await stream.ReadPageAsync(0, partial =>
                {
                    // Show the first rows (and start the file read) before the page completes.
                    if (Interlocked.Exchange(ref partialApplied, 1) != 0)
                        return;
                    var rows = partial.Select(commit => new CommitItem(commit, now)).ToArray();
                    _ui.Post(() =>
                    {
                        if (!ticket.IsCurrent || _commits.Count > 0)
                            return;
                        Commits = rows;
                        CommitsState.ShowContent();
                        CommitsApplied?.Invoke();
                        if (_selectedCommit == null && rows.Length > 0)
                            SelectCommit(rows[0]);
                    });
                }).WaitAsync(ticket.Token).ConfigureAwait(false);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    // Keep the row objects already shown from the partial page so selection and containers survive.
                    var shown = _commits.ToDictionary(item => item.Commit.Id, StringComparer.Ordinal);
                    var items = page.Items.Select(commit => shown.GetValueOrDefault(commit.Id) ?? new CommitItem(commit, now)).ToArray();
                    var result = new HistoryPage(tip, page.Number, items, page.HasNext);
                    _pages.Set(tip, result);
                    ApplyPage(result, selectFirst: true);
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (ex is GitException or IOException or ObjectDisposedException or InvalidOperationException)
            {
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    IsLoadingCommits = false;
                    Summary = "Unable to read history";
                    CommitsState.ShowError("Unable to read history", "Try again", new RelayCommand(Enter));
                    var failed = _commitsOperation;
                    _commitsOperation = null;
                    failed?.Fail(ex);
                });
            }
        }, ticket.Token);
    }

    private void ApplyPage(HistoryPage page, bool selectFirst)
    {
        _page = page;
        IsLoadingCommits = false;
        EndCommitsOperation();
        if (page.Commits.Count == 0)
            CommitsState.ShowEmpty("No commits");
        else
            CommitsState.ShowContent();
        var hadRows = _commits.Count > 0;
        var selectedId = _selectedCommit?.Commit.Id;
        if (!_commits.SequenceEqual(page.Commits))
            Commits = page.Commits;
        if (!hadRows)
            CommitsApplied?.Invoke();
        var first = page.Number * (long)PageSize + 1;
        Summary = page.Commits.Count == 0 ? "No commits" : $"Commits {first:N0}–{first + page.Commits.Count - 1:N0}";
        var reselect = selectedId == null ? null : page.Commits.FirstOrDefault(item => item.Commit.Id == selectedId);
        if (reselect != null)
            SelectedCommit = reselect;
        else if (selectFirst && page.Commits.Count > 0)
            SelectCommit(page.Commits[0]);
    }

    public void SelectCommit(CommitItem? commit)
    {
        if (ReferenceEquals(commit, _selectedCommit) || commit != null && commit.Commit.Id == _selectedCommit?.Commit.Id)
        {
            SelectedCommit = commit;
            return;
        }
        SelectedCommit = commit;
        Files = [];
        SelectedFile = null;
        _fileFilter = "";
        Raise(nameof(FileFilter));
        if (commit == null)
        {
            _filesRead.Cancel();
            IsLoadingFiles = false;
            FilesSummary = "";
            EndFilesOperation();
            FilesState.ShowContent();
            Comparison.Clear("Select a commit");
            return;
        }
        LoadFiles(commit, selectFirst: true);
    }

    private void LoadFiles(CommitItem commit, bool selectFirst)
    {
        if (_owner.Session is not { } session)
            return;
        var parent = commit.FirstParent;
        if (_files.TryGet((commit.Commit.Id, parent), out var cached))
        {
            _filesRead.Cancel();
            EndFilesOperation();
            ApplyFiles(cached, selectFirst);
            return;
        }

        var ticket = _filesRead.Begin();
        IsLoadingFiles = true;
        FilesSummary = "Reading changed files…";
        FilesState.ShowLoading("Reading changed files…");
        Comparison.Clear("Select a file from this commit");
        EndFilesOperation();
        var operation = _filesOperation = _owner.Operations.Start("Reading files in this commit…", OperationOptions.BackgroundRead);
        operation.Token.Register(() => _ui.Post(() =>
        {
            if (!ticket.IsCurrent || !ReferenceEquals(_filesOperation, operation))
                return;
            _filesRead.Cancel();
            IsLoadingFiles = false;
            FilesSummary = "";
            FilesState.ShowEmpty("Reading changed files was cancelled", "Try again",
                new RelayCommand(() => { if (_selectedCommit is { } again) LoadFiles(again, selectFirst: true); }));
            EndFilesOperation(cancelled: true);
        }));
        _ = Task.Run(async () =>
        {
            try
            {
                var files = await session.Git.ListCommitFilesAsync(session.Location, commit.Commit, parent, ticket.Token)
                    .ConfigureAwait(false);
                var items = files.Select(FileItem.FromCommitFile).ToArray();
                _files.Set((commit.Commit.Id, parent), items);
                _ui.Post(() =>
                {
                    if (ticket.IsCurrent && ReferenceEquals(_selectedCommit, commit))
                        ApplyFiles(items, selectFirst);
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (ex is GitException or IOException or ArgumentException)
            {
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    IsLoadingFiles = false;
                    FilesSummary = "Unable to load changed files";
                    FilesState.ShowError("Unable to load the changed files", "Try again",
                        new RelayCommand(() => { if (_selectedCommit is { } again) LoadFiles(again, selectFirst: true); }));
                    var failed = _filesOperation;
                    _filesOperation = null;
                    failed?.Fail(ex);
                });
            }
        }, ticket.Token);
    }

    private void ApplyFiles(FileItem[] items, bool selectFirst)
    {
        IsLoadingFiles = false;
        EndFilesOperation();
        Files = items;
        if (items.Length == 0)
            FilesState.ShowEmpty("This commit has no file changes");
        else
            ApplyFileFilter();
        FilesSummary = $"{items.Length:N0} changed file{(items.Length == 1 ? "" : "s")}";
        FilesApplied?.Invoke();
        if (selectFirst && items.Length > 0)
            SelectFile(items[0]);
        else if (items.Length == 0)
            Comparison.Clear("This commit has no file changes");
    }

    public void SelectFile(FileItem? file)
    {
        SelectedFile = file;
        if (file == null)
        {
            Comparison.Clear("Select a file from this commit");
            return;
        }
        ShowFile(file);
    }

    public DiffRequest? RequestFor(FileItem file) =>
        _owner.Session is { } session && _selectedCommit is { } commit
            ? new DiffRequest(session.Location.CommandDirectory, file.Path, file.OldPath, DiffKind.Commit,
                commit.Commit.Id, commit.FirstParent)
            : null;

    private void ShowFile(FileItem file)
    {
        if (_owner.Session is { } session && RequestFor(file) is { } request)
            Comparison.Show(session.Git, session.Location, request, session.Status.Head);
    }
}
