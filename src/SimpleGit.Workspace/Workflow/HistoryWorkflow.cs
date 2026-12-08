using SimpleGit.Core;
using SimpleGit.Workspace.Caching;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Workflow;

/// <summary>A completed History page: the commits of one page of one tip (and search), as Core read them.</summary>
public sealed record HistoryPage(string Tip, string? Query, int Number, IReadOnlyList<CommitItem> Commits, bool HasNext);

/// <summary>History pages are keyed by repository, tip commit, search and page number: a moved tip misses every key.</summary>
public readonly record struct HistoryPageKey(string Repository, string Tip, string? Query, int Number);

/// <summary>One entry of the merge parent picker ("Parent 2 · a1b2c3d4").</summary>
public sealed record ParentChoice(string Id, int Number, string Label)
{
    public override string ToString() => Label;
}

/// <summary>
/// History: pages of commits (with search), the selection, the selected commit's changed files and the selected file's
/// comparison. Leaving and returning reuses the completed page, file list and comparison. Every read runs on a worker
/// through the operation tracker and is latest-request-wins. UI thread.
/// </summary>
public sealed partial class HistoryWorkflow : ObservableObject
{
    /// <summary>Bounds of the caches (entries, estimated bytes).</summary>
    public const int PageCacheEntries = 32, FileListCacheEntries = 64, CountCacheEntries = 16;
    public const long PageCacheBytes = 24L * 1024 * 1024, FileListCacheBytes = 48L * 1024 * 1024;

    private readonly WorkspaceController _owner;
    private readonly IUiDispatcher _ui;
    private readonly LatestRequest _commitsRead = new();
    private readonly LatestRequest _filesRead = new();
    private readonly LatestRequest _countRead = new();
    private readonly LatestRequest _revisionRead = new();
    private readonly LruCache<HistoryPageKey, HistoryPage> _pages = new(PageCacheEntries, PageCacheBytes, EstimatePage);
    private readonly LruCache<(string Repository, string Tip), long> _counts = new(CountCacheEntries);
    private readonly LruCache<(string Repository, string Commit, string? Parent), FileItem[]> _files =
        new(FileListCacheEntries, FileListCacheBytes, EstimateFiles);
    private PagedStream<Commit>? _stream;
    private (string Repository, string Tip, string? Query)? _streamKey;
    private int? _pageSize = GitRepository.HistoryPageSize;
    private int _pageNumber;
    private HistoryPage? _page;
    private HistoryPageKey? _reading;
    private IReadOnlyList<CommitItem> _commits = [];
    private CommitItem? _selectedCommit;
    private IReadOnlyList<CommitItem> _selectedCommits = [];
    private IReadOnlyList<FileItem> _fileItems = [];
    private IReadOnlyList<FileItem> _visibleFiles = [];
    private FileItem? _selectedFile;
    private IReadOnlyList<ParentChoice> _parents = [];
    private ParentChoice? _selectedParent;
    private bool _isLoadingCommits;
    private bool _isLoadingFiles;
    private bool _isSearching;
    private bool _isReadingRevisions;
    private bool _searchCancelled;
    private bool _resumeOnEnter;
    private string _searchText = "";
    private string? _activeQuery;
    private string _summary = "Commits at the selected checkout";
    private string _summaryTooltip = "Commits at the selected checkout";
    private string _filesSummary = "";
    private string _fileFilter = "";
    private Operation? _commitsOperation;
    private Operation? _filesOperation;
    private Eligibility _undo = Eligibility.No("Select the latest commit to undo it");
    private Eligibility _squash = Eligibility.No("Select two or more consecutive commits to squash them");
    private SquashPlan? _squashPlan;
    private readonly LatestRequest _unpushedRead = new();
    // Exact unpushed IDs (Core: rev-list @{upstream}..HEAD, merges' side commits included) for one session object;
    // every refresh makes a new session, so a refresh asks again (Core answers from its stamp cache when unchanged).
    private (WorkspaceSession Session, IReadOnlySet<string> Ids)? _unpushed;
    private WorkspaceSession? _unpushedRequested;

    internal HistoryWorkflow(WorkspaceController owner, IUiDispatcher ui, ComparisonService service)
    {
        _owner = owner;
        _ui = ui;
        Comparison = new ComparisonWorkflow(ui, service, "Select a file from this commit", owner.Time) { Tracker = owner.Operations };
        CommitsState = new ViewState(ui, owner.Time);
        FilesState = new ViewState(ui, owner.Time);
        owner.Operations.StateChanged += RefreshEligibility;
        Comparison.DocumentCompleted += SchedulePrewarm;
    }

    private ITimer? _prewarm;

    /// <summary>
    /// R32's warm preview: 180 ms after a file's comparison completes, the next file of the commit is read into the cache
    /// (small comparisons only), so stepping through a commit's files shows each at once.
    /// </summary>
    private void SchedulePrewarm(ComparisonDocument shown)
    {
        _prewarm?.Dispose();
        if (_selectedFile is not { } file || shown.Status != ComparisonStatus.Complete)
            return;
        _prewarm = _owner.Time.CreateTimer(_ => _ui.Post(() =>
        {
            if (!ReferenceEquals(_selectedFile, file) || _owner.Session is not { } session || _owner.View != WorkspaceView.History)
                return;
            var index = IndexOf(_visibleFiles, file);
            if (index < 0 || index + 1 >= _visibleFiles.Count || RequestFor(_visibleFiles[index + 1]) is not { } next)
                return;
            Comparison.Prewarm(session.Git, session.Location, next, session.Status.Head);
        }), null, TimeSpan.FromMilliseconds(180), Timeout.InfiniteTimeSpan);
    }

    private static int IndexOf(IReadOnlyList<FileItem> files, FileItem file)
    {
        for (var index = 0; index < files.Count; index++)
            if (ReferenceEquals(files[index], file))
                return index;
        return -1;
    }

    public ComparisonWorkflow Comparison { get; }

    /// <summary>Loading, empty and error message for the commit list.</summary>
    public ViewState CommitsState { get; }

    /// <summary>Loading, empty and error message for the changed-files list.</summary>
    public ViewState FilesState { get; }

    // ------------------------------------------------------------------ list, paging and summary

    public IReadOnlyList<CommitItem> Commits { get => _commits; private set => Set(ref _commits, value); }
    public HistoryPage? Page => _page;
    public int PageNumber => _pageNumber;

    /// <summary>Commits per page as Core reads them (learned from a full page; Core's default until then).</summary>
    public int? PageSize => _pageSize;

    public bool IsLoadingCommits
    {
        get => _isLoadingCommits;
        private set { if (Set(ref _isLoadingCommits, value)) RaisePaging(); }
    }

    /// <summary>A search read is running (the summary counts matches so far).</summary>
    public bool IsSearching { get => _isSearching; private set => Set(ref _isSearching, value); }

    /// <summary>"1–200 of 12,345", "Matches 1–37", "4 matches so far · searching…", "Search cancelled · …".</summary>
    public string Summary { get => _summary; private set => Set(ref _summary, value); }

    /// <summary>Always describes the same state as <see cref="Summary"/> (inconsistency 14).</summary>
    public string SummaryTooltip { get => _summaryTooltip; private set => Set(ref _summaryTooltip, value); }

    public bool CanGoNewer => _pageNumber > 0 && !_isLoadingCommits && _page != null;
    public bool CanGoOlder => _page is { HasNext: true } && !_isLoadingCommits;

    /// <summary>Raised when the first commit rows of a read are applied (the bench's "first row" milestone).</summary>
    public event Action? CommitsApplied;
    /// <summary>Raised when the first rows of a search are applied.</summary>
    public event Action? SearchResultsApplied;
    public event Action? FilesApplied;

    // ------------------------------------------------------------------ search

    /// <summary>The search field. Editing does not search (Enter does); clearing it returns to the full history.</summary>
    public string SearchText
    {
        get => _searchText;
        set
        {
            value ??= "";
            if (!Set(ref _searchText, value))
                return;
            Raise(nameof(HasSearchText));
            if (value.Trim().Length == 0 && (_activeQuery != null || _searchCancelled))
                ClearSearch();
            else if (_searchCancelled && value.Trim() != _activeQuery)
                _searchCancelled = false;
        }
    }

    /// <summary>The query whose results are shown (null: the full history).</summary>
    public string? ActiveQuery { get => _activeQuery; private set { if (Set(ref _activeQuery, value)) Raise(nameof(IsSearchActive)); } }
    public bool IsSearchActive => _activeQuery != null;
    public bool HasSearchText => _searchText.Length > 0;

    /// <summary>Starts the search for <see cref="SearchText"/> now (Enter).</summary>
    public void Search()
    {
        var query = _searchText.Trim();
        if (query.Length == 0)
        {
            ClearSearch();
            return;
        }
        if (_owner.Session is not { } session || TipOf(session) is not { } tip)
            return;
        if (query == _activeQuery && !_searchCancelled && (_isSearching || _page?.Query == query))
            return;
        ActiveQuery = query;
        _searchCancelled = false;
        _pageNumber = 0;
        Read(session, tip, query, 0, selectFirst: false);
    }

    /// <summary>Clears the search (Esc, the clear button) and shows the full history again.</summary>
    public void ClearSearch()
    {
        var hadSearch = _activeQuery != null || _searchCancelled || _isSearching;
        if (_searchText.Length > 0)
        {
            _searchText = "";
            Raise(nameof(SearchText));
        }
        Raise(nameof(HasSearchText));
        if (!hadSearch)
            return;
        ActiveQuery = null;
        _searchCancelled = false;
        _pageNumber = 0;
        if (_owner.Session is { } session && TipOf(session) is { } tip)
            Read(session, tip, null, 0, selectFirst: _selectedCommit == null);
    }

    // ------------------------------------------------------------------ selection and eligibility

    /// <summary>The commit whose files are shown (the focused row of the selection).</summary>
    public CommitItem? SelectedCommit { get => _selectedCommit; private set => Set(ref _selectedCommit, value); }

    /// <summary>Every selected commit, in selection order (use <see cref="SelectedInListOrder"/> to copy).</summary>
    public IReadOnlyList<CommitItem> SelectedCommits
    {
        get => _selectedCommits;
        private set
        {
            if (Set(ref _selectedCommits, value))
            {
                Raise(nameof(SelectionCount));
                RefreshEligibility();
            }
        }
    }

    public int SelectionCount => _selectedCommits.Count;

    /// <summary>The selected commits in history order (inconsistency 22).</summary>
    public IReadOnlyList<CommitItem> SelectedInListOrder => HistoryRules.InListOrder(_selectedCommits, _commits);

    public Eligibility Undo { get => _undo; private set => Set(ref _undo, value); }
    public Eligibility Squash { get => _squash; private set { if (Set(ref _squash, value)) Raise(nameof(SquashLabel)); } }
    public SquashPlan? SquashPlan => _squashPlan;

    /// <summary>The selection bar appears for two or more selected commits; its button explains ineligibility.</summary>
    public bool ShowSquashBar => _selectedCommits.Count >= 2;
    public string SquashLabel => _squashPlan is { } plan ? $"Squash {plan.OldestFirst.Count} commits…" : $"Squash {_selectedCommits.Count} commits…";
    public string SelectionText => $"{_selectedCommits.Count:N0} commits selected";

    /// <summary>A revision read (commit messages) is running; it blocks undo and squash like R32's _revisionRead.</summary>
    public bool IsReadingRevisions { get => _isReadingRevisions; private set { if (Set(ref _isReadingRevisions, value)) RefreshEligibility(); } }

    /// <summary>Applies the list's selection (multi-selection with Ctrl/Shift). <paramref name="primary"/> drives the files.</summary>
    public void SetSelection(IReadOnlyList<CommitItem> selected, CommitItem? primary)
    {
        SelectedCommits = selected.ToArray();
        Raise(nameof(ShowSquashBar));
        Raise(nameof(SelectionText));
        if (primary != null || selected.Count == 0)
            SelectCommit(primary ?? (selected.Count > 0 ? selected[0] : null), fromList: true);
    }

    /// <summary>Selects one commit (and only it) and shows its files.</summary>
    public void SelectCommit(CommitItem? commit) => SelectCommit(commit, fromList: false);

    private void SelectCommit(CommitItem? commit, bool fromList)
    {
        if (!fromList)
        {
            SelectedCommits = commit == null ? [] : [commit];
            Raise(nameof(ShowSquashBar));
            Raise(nameof(SelectionText));
        }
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
        ParentChoices = commit is { IsMerge: true }
            ? commit.Commit.Parents.Select((id, index) => new ParentChoice(id, index + 1, $"Parent {index + 1} · {id[..Math.Min(8, id.Length)]}")).ToArray()
            : [];
        _selectedParent = ParentChoices.Count > 0 ? ParentChoices[0] : null;
        Raise(nameof(SelectedParent));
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

    /// <summary>Re-evaluates undo and squash (selection, status, running writes and revision reads).</summary>
    public void RefreshEligibility()
    {
        var session = _owner.Session;
        if (session == null)
        {
            Undo = Eligibility.No("Open a repository first");
            Squash = Eligibility.No("Open a repository first");
            _squashPlan = null;
            _cherryPickPlan = null;
            CherryPick = Eligibility.No("Open a repository first");
            return;
        }
        var busy = _owner.Operations.IsWriting || _isReadingRevisions;
        var bare = session.Location.IsBare;
        RefreshCherryPick(session, bare, _owner.Operations.IsWriting);
        if (IsOtherBranch)
        {
            // Undo and squash edit the checked-out branch: they need its own history on screen.
            Undo = Eligibility.No("Show this checkout's history to undo a commit");
            Squash = Eligibility.No("Show this checkout's history to squash commits");
            _squashPlan = null;
            Raise(nameof(SquashPlan));
            Raise(nameof(SquashLabel));
            foreach (var item in _commits)
                item.CanUndo = false;
            return;
        }
        var selected = _selectedCommits.Select(item => item.Commit).ToArray();
        Undo = HistoryRules.CanUndo(selected, session.Status, bare, busy);
        // The chain is built only when a squash is possible at all (two or more selected).
        (var squash, _squashPlan) = HistoryRules.CanSquash(selected, selected.Length >= 2 ? LoadedChain(session) : [],
            session.Status, bare, busy);
        Squash = squash;
        Raise(nameof(SquashPlan));
        Raise(nameof(SquashLabel));
        var tipEligible = HistoryRules.CanEditHistory(session.Status, bare, busy).Allowed;
        foreach (var item in _commits)
            item.CanUndo = tipEligible && string.Equals(item.Commit.Id, session.Status.Head, StringComparison.OrdinalIgnoreCase);
    }

    /// <summary>The first-parent chain from the tip through the full-history pages read for this tip.</summary>
    private IReadOnlyList<Commit> LoadedChain(WorkspaceSession session)
    {
        if (session.Status.Head is not { } tip)
            return [];
        var loaded = new List<Commit>();
        for (var number = 0; _pages.TryGet(new HistoryPageKey(session.Location.CommonDirectory, tip, null, number), out var page); number++)
        {
            loaded.AddRange(page.Commits.Select(item => item.Commit));
            if (!page.HasNext)
                break;
        }
        return HistoryRules.FirstParentChain(tip, loaded);
    }

    /// <summary>
    /// Unpushed marks. The rows are marked at once from the loaded first-parent chain (a subset of the truth), and the
    /// exact set arrives after the rows from Core (<see cref="GitRepository.ListUnpushedCommitsAsync"/>), off the
    /// first-row path; the latest request wins and a result for an older session is dropped.
    /// </summary>
    private void UpdateMarks(WorkspaceSession session)
    {
        ApplyMarks(session);
        RequestUnpushed(session);
    }

    private void ApplyMarks(WorkspaceSession session)
    {
        ApplyMissingMarks(session);
        if (IsOtherBranch)
        {
            foreach (var item in _commits)
                item.IsUnpushed = false;
            return;
        }
        var unpushed = HistoryRules.Unpushed(LoadedChain(session), session.Status);
        var exact = _unpushed is { } known && ReferenceEquals(known.Session, session) ? known.Ids : null;
        foreach (var item in _commits)
            item.IsUnpushed = unpushed.Contains(item.Commit.Id) || exact?.Contains(item.Commit.Id) == true;
    }

    private void RequestUnpushed(WorkspaceSession session)
    {
        RequestMissing(session);
        // Another branch on screen: its rows carry the missing marks, not unpushed ones.
        if (IsOtherBranch)
            return;
        // Nothing ahead of an upstream (or none): there is nothing to mark and nothing to read.
        if (session.Status.Upstream == null || session.Status.Ahead <= 0 || session.Status.Head == null)
        {
            _unpushedRead.Cancel();
            _unpushedRequested = session;
            _unpushed = (session, new HashSet<string>(StringComparer.OrdinalIgnoreCase));
            return;
        }
        if (ReferenceEquals(_unpushedRequested, session))
            return;
        _unpushedRequested = session;
        var ticket = _unpushedRead.Begin();
        _ = Task.Run(async () =>
        {
            try
            {
                var result = await session.Git.ListUnpushedCommitsAsync(session.Location, token: OffUiCancellation.From(ticket.Token))
                    .ConfigureAwait(false);
                var ids = result.Ids.ToHashSet(StringComparer.OrdinalIgnoreCase);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent || !ReferenceEquals(_owner.Session, session))
                        return;
                    _unpushed = (session, ids);
                    ApplyMarks(session);
                    UnpushedApplied?.Invoke();
                });
            }
            catch (Exception ex) when (ex is OperationCanceledException or GitException or IOException or InvalidOperationException
                                           or ObjectDisposedException)
            {
                // The first-parent marks stay; the next refresh (a new session) asks again.
            }
        }, ticket.Token);
    }

    /// <summary>Raised on the UI thread when the exact unpushed marks were applied to the rows.</summary>
    public event Action? UnpushedApplied;

    // ------------------------------------------------------------------ changed files

    public IReadOnlyList<FileItem> Files
    {
        get => _fileItems;
        private set
        {
            if (Set(ref _fileItems, value))
            {
                ApplyFileFilter();
                Raise(nameof(CanFilterFiles));
            }
        }
    }

    /// <summary>The changed files shown (filtered).</summary>
    public IReadOnlyList<FileItem> VisibleFiles { get => _visibleFiles; private set => Set(ref _visibleFiles, value); }
    public FileItem? SelectedFile { get => _selectedFile; private set => Set(ref _selectedFile, value); }
    public bool IsLoadingFiles { get => _isLoadingFiles; private set => Set(ref _isLoadingFiles, value); }
    public string FilesSummary { get => _filesSummary; private set => Set(ref _filesSummary, value); }
    public bool CanFilterFiles => _fileItems.Count > 0;

    /// <summary>Filters the changed files by path or old path (case-insensitive substring).</summary>
    public string FileFilter
    {
        get => _fileFilter;
        set
        {
            if (Set(ref _fileFilter, value ?? ""))
                ApplyFileFilter();
        }
    }

    /// <summary>Parents of a merge commit (first parent by default); empty for ordinary and root commits.</summary>
    public IReadOnlyList<ParentChoice> ParentChoices
    {
        get => _parents;
        private set { if (Set(ref _parents, value)) Raise(nameof(IsMerge)); }
    }

    public bool IsMerge => _parents.Count > 1;

    public ParentChoice? SelectedParent
    {
        get => _selectedParent;
        set
        {
            if (value == null || Equals(value, _selectedParent) || _selectedCommit is not { } commit)
                return;
            _selectedParent = value;
            Raise();
            Files = [];
            SelectedFile = null;
            LoadFiles(commit, selectFirst: true);
        }
    }

    private string? ParentId => _selectedParent?.Id ?? _selectedCommit?.FirstParent;

    private void ApplyFileFilter()
    {
        var filter = _fileFilter.Trim();
        VisibleFiles = filter.Length == 0 ? _fileItems
            : _fileItems.Where(file => file.Path.Contains(filter, StringComparison.OrdinalIgnoreCase) ||
                                       file.OldPath?.Contains(filter, StringComparison.OrdinalIgnoreCase) == true).ToArray();
        if (_fileItems.Count > 0 && _visibleFiles.Count == 0)
            FilesState.ShowEmpty($"No changed file matches “{filter}”");
        else if (_fileItems.Count > 0)
            FilesState.ShowContent();
        if (_fileItems.Count > 0)
            FilesSummary = DescribeFiles();
        if (_selectedFile != null && filter.Length > 0 && !_visibleFiles.Contains(_selectedFile))
        {
            // The shown file no longer matches: the comparison goes back to its placeholder (R32).
            SelectedFile = null;
            Comparison.Clear("Select a file from this commit");
        }
    }

    private string DescribeFiles()
    {
        var total = _fileItems.Count;
        var noun = total == 1 ? "changed file" : "changed files";
        var text = _visibleFiles.Count == total ? $"{total:N0} {noun}" : $"{_visibleFiles.Count:N0} of {total:N0} {noun}";
        return _selectedCommit is { IsRoot: true } ? $"{text} · root commit" : text;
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
            ? new DiffRequest(session.Location.CommandDirectory, file.Path, file.OldPath, DiffKind.Commit, commit.Commit.Id, ParentId)
            : null;

    private void ShowFile(FileItem file)
    {
        if (_owner.Session is { } session && RequestFor(file) is { } request)
            Comparison.Show(session.Git, session.Location, request, session.Status.Head);
    }

    // ------------------------------------------------------------------ entering and leaving

    internal void Reset()
    {
        ResetBranch();
        _unpushedRead.Cancel();
        _unpushed = null;
        _unpushedRequested = null;
        _commitsRead.Cancel();
        _filesRead.Cancel();
        _countRead.Cancel();
        _revisionRead.Cancel();
        DisposeStream();
        _page = null;
        _reading = null;
        _pageNumber = 0;
        _pages.Clear();
        _files.Clear();
        _counts.Clear();
        Commits = [];
        SelectedCommits = [];
        SelectedCommit = null;
        Files = [];
        SelectedFile = null;
        ParentChoices = [];
        _selectedParent = null;
        _searchText = "";
        Raise(nameof(SearchText));
        Raise(nameof(HasSearchText));
        ActiveQuery = null;
        _searchCancelled = _resumeOnEnter = false;
        IsLoadingCommits = IsLoadingFiles = IsSearching = false;
        SetSummary("Commits at the selected checkout");
        FilesSummary = "";
        EndCommitsOperation();
        EndFilesOperation();
        CommitsState.ShowContent();
        FilesState.ShowContent();
        Comparison.Clear("Select a file from this commit");
        RaisePaging();
        RefreshEligibility();
    }

    /// <summary>The History view became visible (or the checkout was refreshed while it is visible).</summary>
    public void Enter()
    {
        if (_owner.Session is not { } session)
            return;
        ReadBranches(session);
        var tip = TipOf(session);
        if (tip == null)
        {
            SetSummary("This checkout has no commits");
            Commits = [];
            CommitsState.ShowEmpty("This checkout has no commits");
            RefreshEligibility();
            return;
        }
        if (_searchCancelled && !_resumeOnEnter)
        {
            RefreshEligibility();
            return;
        }

        var repository = session.Location.CommonDirectory;
        if (_page is { } shown && shown.Tip == tip && shown.Query == _activeQuery && shown.Number == _pageNumber && !_isLoadingCommits &&
            !_resumeOnEnter)
        {
            // Unchanged History: keep rows, selection, scroll positions and the completed comparison.
            UpdateMarks(session);
            RefreshEligibility();
            if (shown is { Query: null, HasNext: true })
                ReadCount(session, tip); // a count cancelled by leaving resumes (no-op when known)
            if (_selectedFile != null)
                ShowFile(_selectedFile);
            else if (_selectedCommit != null && _fileItems.Count == 0 && !_isLoadingFiles)
                LoadFiles(_selectedCommit, selectFirst: true);
            return;
        }
        _resumeOnEnter = false;
        if (_page != null && _page.Tip != tip)
        {
            // The tip moved (commit, undo, squash, pull): its pages are stale; start again at the newest commit.
            _pageNumber = 0;
            SelectedCommits = [];
        }
        if (_isLoadingCommits && _reading is { } reading && reading == new HistoryPageKey(repository, tip, _activeQuery, _pageNumber))
            return;
        Read(session, tip, _activeQuery, _pageNumber, selectFirst: _activeQuery == null);
    }

    /// <summary>The History view was hidden: unfinished reads are cancelled (a search resumes on return), completed results stay.</summary>
    public void Leave()
    {
        if (_isLoadingCommits)
        {
            _commitsRead.Cancel();
            DisposeStream();
            _reading = null;
            IsLoadingCommits = false;
            var wasSearch = _isSearching;
            IsSearching = false;
            _resumeOnEnter = true;
            _page = null;
            if (wasSearch)
                SetSummary("Search paused · it continues when you return to History");
            CommitsState.ShowContent();
            EndCommitsOperation(cancelled: true);
        }
        _countRead.Cancel();
        if (_isLoadingFiles)
        {
            _filesRead.Cancel();
            IsLoadingFiles = false;
            Files = [];
            SelectedFile = null;
            FilesSummary = "";
            FilesState.ShowContent();
            EndFilesOperation(cancelled: true);
        }
        Comparison.Suspend("Select a file from this commit");
    }

    // ------------------------------------------------------------------ paging

    public void NewerPage()
    {
        if (!CanGoNewer || _owner.Session is not { } session || TipOf(session) is not { } tip)
            return;
        _pageNumber--;
        Read(session, tip, _activeQuery, _pageNumber, selectFirst: _activeQuery == null);
    }

    public void OlderPage()
    {
        if (!CanGoOlder || _owner.Session is not { } session || TipOf(session) is not { } tip)
            return;
        _pageNumber++;
        Read(session, tip, _activeQuery, _pageNumber, selectFirst: _activeQuery == null);
    }

    private void RaisePaging()
    {
        Raise(nameof(CanGoNewer));
        Raise(nameof(CanGoOlder));
        PagingChanged?.Invoke();
    }

    /// <summary>Raised when the newer/older commands may have changed state.</summary>
    public event Action? PagingChanged;

    // ------------------------------------------------------------------ reading pages

    private void Read(WorkspaceSession session, string tip, string? query, int number, bool selectFirst)
    {
        var repository = session.Location.CommonDirectory;
        var key = new HistoryPageKey(repository, tip, query, number);
        if (_pages.TryGet(key, out var cached))
        {
            _commitsRead.Cancel();
            _reading = null;
            EndCommitsOperation();
            IsSearching = false;
            ApplyPage(session, cached, selectFirst);
            return;
        }

        var ticket = _commitsRead.Begin();
        _reading = key;
        var stream = EnsureStream(session, tip, query);
        IsLoadingCommits = true;
        IsSearching = query != null;
        var previousPrimary = _selectedCommit?.Commit.Id;
        var previousSelection = _selectedCommits.Select(item => item.Commit.Id).ToHashSet(StringComparer.Ordinal);
        Commits = [];
        SelectedCommits = [];
        Raise(nameof(ShowSquashBar));
        var text = query == null
            ? number == 0 ? "Reading commits…" : "Reading older commits…"
            : LooksLikeCommitId(query) ? $"Searching for commit {query}…" : "Searching commit messages…";
        SetSummary(query == null ? "Reading commits…" : "Searching…",
            query == null ? $"Reading commits at {Short(tip)}" : $"Searching for “{query}” · Esc clears the search");
        CommitsState.ShowLoading(query == null ? "Reading commits…" : $"Searching for “{query}”…");
        EndCommitsOperation();
        // The first page is automatic (it does not clear an error); paging and searching are the user's.
        var operation = _commitsOperation = _owner.Operations.Start(text,
            query == null && number == 0 ? OperationOptions.BackgroundRead : OperationOptions.Read);
        operation.Token.Register(() => _ui.Post(() =>
        {
            if (!ticket.IsCurrent || !ReferenceEquals(_commitsOperation, operation))
                return;
            _commitsRead.Cancel();
            DisposeStream();
            _reading = null;
            _page = null;
            IsLoadingCommits = false;
            IsSearching = false;
            if (query != null)
            {
                _searchCancelled = true;
                SetSummary("Search cancelled · edit the query or press Enter to retry",
                    $"The search for “{query}” was cancelled. Edit the query or press Enter to search again.");
                CommitsState.ShowEmpty("Search cancelled", "Search again", new RelayCommand(() => { _searchCancelled = false; Search(); }));
            }
            else
            {
                SetSummary("Reading commits was cancelled");
                CommitsState.ShowEmpty("Reading commits was cancelled", "Try again", new RelayCommand(RetryCommits));
            }
            EndCommitsOperation(cancelled: true);
            // The list is empty now: the files pane and the comparison do not keep a commit the list no longer shows.
            if (_selectedCommit != null)
                SelectCommit(null);
        }));

        var partialPosted = 0;
        var firstApplied = 0;
        var now = _owner.Time.GetLocalNow();
        _ = Task.Run(async () =>
        {
            try
            {
                var page = await stream.ReadPageAsync(number, partial =>
                {
                    // Full history: show the first rows (and start the file read) before the page completes.
                    // Search: publish the matches as they arrive.
                    if (query == null && Volatile.Read(ref firstApplied) != 0)
                        return;
                    if (Interlocked.Exchange(ref partialPosted, 1) != 0)
                        return;
                    var rows = partial;
                    _ui.Post(() =>
                    {
                        Volatile.Write(ref partialPosted, 0);
                        if (!ticket.IsCurrent || _page?.Tip == tip && _page.Query == query && _page.Number == number)
                            return;
                        ApplyPartial(session, rows, now, query, previousPrimary, previousSelection, selectFirst);
                        if (Interlocked.Exchange(ref firstApplied, 1) == 0)
                        {
                            if (query == null)
                                CommitsApplied?.Invoke();
                            else
                                SearchResultsApplied?.Invoke();
                        }
                    });
                }).WaitAsync(ticket.Token).ConfigureAwait(false);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    // Keep the row objects already shown so selection and containers survive.
                    var shown = _commits.ToDictionary(item => item.Commit.Id, StringComparer.Ordinal);
                    var items = page.Items.Select(commit => shown.GetValueOrDefault(commit.Id) ?? new CommitItem(commit, now)).ToArray();
                    var result = new HistoryPage(tip, query, page.Number, items, page.HasNext);
                    if (page.HasNext && items.Length > 0)
                        _pageSize = items.Length;
                    _pages.Set(key, result);
                    _reading = null;
                    var first = Interlocked.Exchange(ref firstApplied, 1) == 0;
                    RestoreSelection(previousPrimary, previousSelection, items);
                    ApplyPage(session, result, selectFirst);
                    if (first)
                    {
                        if (query == null)
                            CommitsApplied?.Invoke();
                        else
                            SearchResultsApplied?.Invoke();
                    }
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (ex is GitException or IOException or ObjectDisposedException or InvalidOperationException
                                           or ArgumentException)
            {
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    DisposeStream();
                    _reading = null;
                    IsLoadingCommits = false;
                    IsSearching = false;
                    var summary = query == null ? "Unable to read history" : "Unable to search history";
                    SetSummary(summary, $"{summary}: {OperationError.From(ex).Summary}");
                    CommitsState.ShowError($"{summary}. {OperationError.From(ex).Summary}", "Try again", new RelayCommand(RetryCommits));
                    var failed = _commitsOperation;
                    _commitsOperation = null;
                    failed?.Fail(ex);
                });
            }
        }, ticket.Token);
    }

    /// <summary>Retries the last read (Try again).</summary>
    public void RetryCommits()
    {
        _searchCancelled = false;
        if (_owner.Session is { } session && TipOf(session) is { } tip)
            Read(session, tip, _activeQuery, _pageNumber, selectFirst: _activeQuery == null);
    }

    private void ApplyPartial(WorkspaceSession session, IReadOnlyList<Commit> partial, DateTimeOffset now, string? query,
        string? previousPrimary, IReadOnlySet<string> previousSelection, bool selectFirst)
    {
        var shown = _commits.ToDictionary(item => item.Commit.Id, StringComparer.Ordinal);
        var rows = partial.Select(commit => shown.GetValueOrDefault(commit.Id) ?? new CommitItem(commit, now)).ToArray();
        Commits = rows;
        if (rows.Length > 0)
            CommitsState.ShowContent();
        if (query != null)
            SetSummary($"{rows.Length:N0} match{(rows.Length == 1 ? "" : "es")} so far · searching…",
                $"Searching for “{query}”: {rows.Length:N0} matching commit{(rows.Length == 1 ? "" : "s")} on this page so far");
        RestoreSelection(previousPrimary, previousSelection, rows);
        if (_selectedCommits.Count == 0 && selectFirst && rows.Length > 0)
            SelectCommit(rows[0]);
        UpdateMarks(session);
        RefreshEligibility();
    }

    private void RestoreSelection(string? primary, IReadOnlySet<string> selection, IReadOnlyList<CommitItem> rows)
    {
        if (selection.Count == 0 && primary == null || _selectedCommits.Count > 0)
            return;
        var restored = rows.Where(item => selection.Contains(item.Commit.Id)).ToArray();
        if (restored.Length == 0)
            return;
        var focused = restored.FirstOrDefault(item => item.Commit.Id == primary) ?? restored[0];
        SetSelection(restored, focused);
    }

    private void ApplyPage(WorkspaceSession session, HistoryPage page, bool selectFirst)
    {
        _page = page;
        IsLoadingCommits = false;
        IsSearching = false;
        EndCommitsOperation();
        if (!ReferenceEquals(_commits, page.Commits) && !_commits.SequenceEqual(page.Commits))
            Commits = page.Commits;
        if (page.Commits.Count == 0)
            CommitsState.ShowEmpty(page.Query == null ? "No commits" : $"No commit matches “{page.Query}”",
                page.Query == null ? null : "Clear search", page.Query == null ? null : new RelayCommand(ClearSearch));
        else
            CommitsState.ShowContent();
        if (TakePendingSelection(page.Commits) is { Count: > 0 } pending)
            SetSelection(pending, pending[0]);
        if (_selectedCommits.Count == 0)
        {
            var reselect = _selectedCommit == null ? null
                : page.Commits.FirstOrDefault(item => item.Commit.Id == _selectedCommit.Commit.Id);
            if (reselect != null)
                SetSelection([reselect], reselect);
            else if (selectFirst && page.Commits.Count > 0)
                SelectCommit(page.Commits[0]);
            else if (_selectedCommit != null)
                // The shown commit is not in the list (a search without it, or no match at all): the files pane and the
                // comparison show the empty selection until a row is selected, not a commit the list no longer has.
                SelectCommit(null);
        }
        UpdateSummary(session, page);
        UpdateMarks(session);
        RefreshEligibility();
        RaisePaging();
        if (page.Query == null && page.Number == 0 && page.HasNext)
            ReadCount(session, page.Tip);
    }

    private void UpdateSummary(WorkspaceSession session, HistoryPage page)
    {
        var count = page.Commits.Count;
        var size = _pageSize ?? count;
        var first = (long)page.Number * size + 1;
        var last = first + count - 1;
        if (page.Query == null)
        {
            if (count == 0)
            {
                SetSummary("No commits");
                return;
            }
            long? total = !page.HasNext ? last : _counts.TryGet((session.Location.CommonDirectory, page.Tip), out var known) ? known : null;
            var range = $"{first:N0}–{last:N0}";
            var branch = ShownBranchName(session) ?? $"detached HEAD at {Short(page.Tip)}";
            SetSummary(total is { } all ? $"{range} of {all:N0}" : range,
                total is { } exact ? $"Commits {range} of {exact:N0} on {branch}" : $"Commits {range} on {branch} (counting the rest…)");
        }
        else if (count == 0)
            SetSummary("No matching commits", $"No commit matches “{page.Query}”");
        else if (page.Number == 0 && !page.HasNext)
            SetSummary($"{count:N0} match{(count == 1 ? "" : "es")}", $"{count:N0} commit{(count == 1 ? "" : "s")} match “{page.Query}”");
        else
            SetSummary($"Matches {first:N0}–{last:N0}", $"Commits {first:N0}–{last:N0} matching “{page.Query}”" +
                (page.HasNext ? " · more on the next page" : ""));
    }

    private void SetSummary(string summary, string? tooltip = null)
    {
        Summary = summary;
        SummaryTooltip = tooltip ?? summary;
    }

    private void ReadCount(WorkspaceSession session, string tip)
    {
        var key = (session.Location.CommonDirectory, tip);
        if (_counts.TryGet(key, out _))
            return;
        var ticket = _countRead.Begin();
        _ = Task.Run(async () =>
        {
            try
            {
                var count = await session.Git.CountCommitsAsync(session.Location, tip, OffUiCancellation.From(ticket.Token)).ConfigureAwait(false);
                _counts.Set(key, count);
                _ui.Post(() =>
                {
                    if (ticket.IsCurrent && _page is { Query: null } page && page.Tip == tip && _owner.Session is { } current)
                        UpdateSummary(current, page);
                });
            }
            catch (Exception ex) when (ex is OperationCanceledException or GitException or IOException or FormatException
                                           or OverflowException or ArgumentException)
            {
                // The range shows without a total.
            }
        }, ticket.Token);
    }

    private PagedStream<Commit> EnsureStream(WorkspaceSession session, string tip, string? query)
    {
        var key = (session.Location.CommonDirectory, tip, query);
        if (_stream != null && _streamKey == key)
            return _stream;
        DisposeStream();
        _streamKey = key;
        // Core's page size (inconsistency 13: never a local constant).
        return _stream = session.Git.OpenHistory(session.Location, tip, GitRepository.HistoryPageSize, search: query);
    }

    private void DisposeStream()
    {
        var stream = _stream;
        _stream = null;
        _streamKey = null;
        if (stream != null)
            _ = Task.Run(async () =>
            {
                try { await stream.DisposeAsync().ConfigureAwait(false); }
                catch (Exception ex) when (ex is ObjectDisposedException or OperationCanceledException or GitException or IOException) { }
            });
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

    // ------------------------------------------------------------------ reading changed files

    private void LoadFiles(CommitItem commit, bool selectFirst)
    {
        if (_owner.Session is not { } session)
            return;
        var parent = ParentId;
        var key = (session.Location.CommonDirectory, commit.Commit.Id, parent);
        if (_files.TryGet(key, out var cached))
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
                var files = await session.Git.ListCommitFilesAsync(session.Location, commit.Commit, parent, OffUiCancellation.From(ticket.Token))
                    .ConfigureAwait(false);
                var items = files.Select(FileItem.FromCommitFile).ToArray();
                _files.Set(key, items);
                _ui.Post(() =>
                {
                    if (ticket.IsCurrent && ReferenceEquals(_selectedCommit, commit) && ParentId == parent)
                        ApplyFiles(items, selectFirst);
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (ex is GitException or IOException or ArgumentException or InvalidOperationException)
            {
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    IsLoadingFiles = false;
                    FilesSummary = "Unable to load changed files";
                    FilesState.ShowError($"Unable to load the changed files. {OperationError.From(ex).Summary}", "Try again",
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
        {
            FilesState.ShowEmpty("This commit has no file changes");
            FilesSummary = _selectedCommit is { IsRoot: true } ? "No files · root commit" : "No changed files";
        }
        else
            ApplyFileFilter();
        FilesApplied?.Invoke();
        if (selectFirst && _visibleFiles.Count > 0)
            SelectFile(_visibleFiles[0]);
        else if (items.Length == 0)
            Comparison.Clear("This commit has no file changes");
    }

    // ------------------------------------------------------------------ commit messages (copy, squash)

    /// <summary>
    /// Reads full commit messages under a cancellable revision read ("Reading commit messages…"). Returns null when it
    /// was cancelled, superseded or failed (a failure is reported in the status row).
    /// </summary>
    public async Task<IReadOnlyList<string>?> ReadMessagesAsync(IReadOnlyList<Commit> commits)
    {
        if (_owner.Session is not { } session || commits.Count == 0)
            return null;
        var ticket = _revisionRead.Begin();
        IsReadingRevisions = true;
        var operation = _owner.Operations.Start("Reading commit messages…", OperationOptions.Read);
        using var linkedSource = CancellationTokenSource.CreateLinkedTokenSource(ticket.Token, operation.Token);
        var token = OffUiCancellation.From(linkedSource.Token);
        try
        {
            var ids = commits.Select(commit => commit.Id).ToArray();
            var messages = await Task.Run(() => session.Git.ReadMessagesAsync(session.Location, ids, token), token)
                .ConfigureAwait(true);
            if (!ticket.IsCurrent || !ReferenceEquals(_owner.Session?.Location, session.Location))
            {
                operation.Cancelled();
                return null;
            }
            operation.Complete();
            return messages;
        }
        catch (OperationCanceledException)
        {
            operation.Cancelled();
            return null;
        }
        catch (Exception ex) when (OperationTracker.IsReportable(ex))
        {
            operation.Fail(ex);
            return null;
        }
        finally
        {
            if (ticket.IsCurrent || !_revisionRead.IsCurrent(ticket.Generation))
                IsReadingRevisions = false;
        }
    }

    // ------------------------------------------------------------------ helpers

    private static bool LooksLikeCommitId(string query) =>
        query.Length is >= 4 and <= 64 && query.All(Uri.IsHexDigit) && (query.Length >= 7 || query.Any(char.IsLetter));

    private static string Short(string id) => id.Length > 8 ? id[..8] : id;

    private static long EstimatePage(HistoryPage page) =>
        256 + page.Commits.Sum(item => 320L + 2L * (item.Commit.Subject.Length + item.Commit.Author.Length));

    private static long EstimateFiles(FileItem[] files) =>
        64 + files.Sum(file => 200L + 2L * (file.Path.Length + (file.OldPath?.Length ?? 0)));
}
