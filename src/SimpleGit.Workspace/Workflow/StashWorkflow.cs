using System.Globalization;
using System.Windows.Input;
using SimpleGit.Core;
using SimpleGit.Workspace.Caching;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Workflow;

/// <summary>Where the Changes tab is: its own lists, the stash list, or one stash.</summary>
public enum StashPage { None, List, Detail }

/// <summary>How the last page change came about (the view decides where keyboard focus goes).</summary>
public enum StashNavigation { Open, Back, Close }

/// <summary>
/// A stash row: the message (Git's automatic "WIP on …" reads "Work in progress"), then the branch it was made on and
/// its relative time. A stash made on the current branch says so (the row and its caption use the accent).
/// </summary>
public sealed class StashItem
{
    public const string WorkInProgress = "Work in progress";

    public StashItem(StashEntry entry, string? currentBranch, DateTimeOffset now)
    {
        Entry = entry;
        Title = entry.IsWorkInProgress || entry.Message.Trim().Length == 0 ? WorkInProgress : entry.Message.Trim();
        BranchText = entry.Branch ?? "detached HEAD";
        IsCurrentBranch = entry.Branch != null && entry.Branch == currentBranch;
        RelativeDate = Formatting.RelativeTimeFormatter.Relative(entry.Created, now);
        AbsoluteDate = Formatting.RelativeTimeFormatter.Absolute(entry.Created, CultureInfo.CurrentCulture);
        // The long date has its own line, like a commit row's: after "On <branch> · " it wrapped inside the tooltip's width.
        Tooltip = $"{Title}\n{AbsoluteDate}\n{(entry.Branch is { } branch ? $"On {branch}" : "On a detached HEAD")} · {entry.Name}";
    }

    public StashEntry Entry { get; }

    /// <summary>The message, or "Work in progress" for Git's automatic one.</summary>
    public string Title { get; }

    /// <summary>The branch it was made on, or "detached HEAD".</summary>
    public string BranchText { get; }

    /// <summary>Made on the branch the open checkout is on.</summary>
    public bool IsCurrentBranch { get; }

    public DateTimeOffset When => Entry.Created;
    public string RelativeDate { get; }

    /// <summary>The absolute local date and time in the current culture; also the row's accessible help text.</summary>
    public string AbsoluteDate { get; }

    /// <summary><c>stash@{n}</c>.</summary>
    public string Name => Entry.Name;

    /// <summary>The row's tooltip, three lines: the message, the absolute local date, "On main · stash@{0}".</summary>
    public string Tooltip { get; }

    /// <summary>What a screen reader says for the row: "Fix the login form, main, this branch, 2 hours ago".</summary>
    public string AccessibleName => $"{Title}, {BranchText}{(IsCurrentBranch ? ", this branch" : "")}, {RelativeDate}";

    /// <summary>Automation peers fall back to the item's text; never the type name.</summary>
    public override string ToString() => AccessibleName;

    /// <summary>The same stash at the same position, shown the same way (a refresh keeps the row object).</summary>
    internal bool SameAs(StashEntry entry, string? currentBranch) =>
        Entry.Id == entry.Id && Entry.Index == entry.Index && Entry.Subject == entry.Subject &&
        IsCurrentBranch == (entry.Branch != null && entry.Branch == currentBranch);
}

/// <summary>
/// The repository's stashes inside the Changes tab: the row under the lists ("Stashes 2 · 1 from this branch"), the
/// stash list, and one stash with its files and the selected file's comparison. Stashes belong to the repository, so
/// every worktree shows the same list. The list is read when a checkout opens and on every refresh (which every write
/// triggers), behind Core's file stamp so an unchanged list costs no Git process; reads are latest-request-wins and run
/// as background operations. A stash's files are immutable and cached by commit ID. UI thread.
/// </summary>
public sealed class StashWorkflow : ObservableObject
{
    public const int FileListCacheEntries = 32;
    public const long FileListCacheBytes = 8L * 1024 * 1024;
    public const string ListPlaceholder = "Open a stash to see its changes";
    public const string FilePlaceholder = "Select a file from this stash";

    private readonly WorkspaceController _owner;
    private readonly IUiDispatcher _ui;
    private readonly LatestRequest _listRead = new();
    private readonly LatestRequest _filesRead = new();
    private readonly LruCache<(string Repository, string Id), StashFile[]> _files =
        new(FileListCacheEntries, FileListCacheBytes, files => 64 + files.Sum(file => 160L + 2L * file.Path.Length));
    private (string Repository, string Stamp, IReadOnlyList<StashEntry> Entries)? _cache;
    private string? _itemsRepository;
    private IReadOnlyList<StashItem> _items = [];
    private StashPage _page;
    private StashNavigation _lastNavigation;
    private StashItem? _listSelection;
    private StashItem? _shown;
    private IReadOnlyList<FileItem> _fileItems = [];
    private Dictionary<FileItem, StashFile> _fileMap = new(ReferenceEqualityComparer.Instance);
    private FileItem? _selectedFile;
    private bool _isLoadingFiles;
    private Operation? _listOperation;
    private Operation? _filesOperation;

    internal StashWorkflow(WorkspaceController owner, IUiDispatcher ui, ComparisonService service)
    {
        _owner = owner;
        _ui = ui;
        Comparison = new ComparisonWorkflow(ui, service, ListPlaceholder, owner.Time) { Tracker = owner.Operations };
        FilesState = new ViewState(ui, owner.Time);
        OpenListCommand = new RelayCommand(OpenList);
        BackCommand = new RelayCommand(Back);
    }

    /// <summary>The selected stash file's comparison (read-only, like a commit's file in History).</summary>
    public ComparisonWorkflow Comparison { get; }

    /// <summary>Loading, empty and error message for a stash's files.</summary>
    public ViewState FilesState { get; }

    public ICommand OpenListCommand { get; }
    public ICommand BackCommand { get; }

    /// <summary>Raised after a stash list was applied (open, refresh, after a write).</summary>
    public event Action? ListApplied;

    /// <summary>Raised when a stash's files were applied.</summary>
    public event Action? FilesApplied;

    // ------------------------------------------------------------------ the list and the row under the Changes lists

    /// <summary>Newest first, as Git lists them.</summary>
    public IReadOnlyList<StashItem> Items
    {
        get => _items;
        private set
        {
            if (!Set(ref _items, value))
                return;
            Raise(nameof(Count));
            Raise(nameof(HasStashes));
            Raise(nameof(FromCurrentBranch));
            Raise(nameof(RowCaption));
            Raise(nameof(HasRowCaption));
            Raise(nameof(RowAccessibleName));
            Raise(nameof(RowTooltip));
        }
    }

    public int Count => _items.Count;
    public bool HasStashes => _items.Count > 0;

    /// <summary>Stashes made on the branch the checkout is on now: the reminder after switching back.</summary>
    public int FromCurrentBranch => _items.Count(item => item.IsCurrentBranch);

    /// <summary>"1 from this branch" (accent, before the row's chevron), or empty.</summary>
    public string RowCaption => FromCurrentBranch is var count and > 0 ? $"{count:N0} from this branch" : "";

    public bool HasRowCaption => FromCurrentBranch > 0;

    /// <summary>"Stashes, 2, 1 from this branch".</summary>
    public string RowAccessibleName => HasRowCaption ? $"Stashes, {Count:N0}, {RowCaption}" : $"Stashes, {Count:N0}";

    public string RowTooltip => Count == 1 ? "Show the stash of this repository" : $"Show the {Count:N0} stashes of this repository";

    // ------------------------------------------------------------------ navigation

    public StashPage Page
    {
        get => _page;
        private set
        {
            if (!Set(ref _page, value))
                return;
            Raise(nameof(IsOpen));
            Raise(nameof(IsListShown));
            Raise(nameof(IsDetailShown));
        }
    }

    /// <summary>The stash list or a stash is shown instead of the Changes lists.</summary>
    public bool IsOpen => _page != StashPage.None;
    public bool IsListShown => _page == StashPage.List;
    public bool IsDetailShown => _page == StashPage.Detail;

    public StashNavigation LastNavigation => _lastNavigation;

    /// <summary>The highlighted row of the list (kept while a stash is open, so Back returns to it).</summary>
    public StashItem? ListSelection { get => _listSelection; set => Set(ref _listSelection, value); }

    /// <summary>The open stash (the detail page).</summary>
    public StashItem? Shown
    {
        get => _shown;
        private set
        {
            if (Set(ref _shown, value))
                ShownChanged?.Invoke();
        }
    }

    /// <summary>Raised when <see cref="Shown"/> changes (the stash commands re-evaluate).</summary>
    public event Action? ShownChanged;

    /// <summary>Shows the stash list (the row under the Changes lists), in the Changes tab.</summary>
    public void OpenList()
    {
        if (!HasStashes || _owner.Session is not { Location.IsBare: false })
            return;
        _owner.SubmoduleList.Close();
        if (_owner.View != WorkspaceView.Changes)
            _owner.SetView(WorkspaceView.Changes);
        ListSelection ??= _items[0];
        if (!_items.Contains(_listSelection!))
            ListSelection = _items[0];
        Navigate(StashPage.List, StashNavigation.Open);
    }

    /// <summary>Opens one stash: its files, the first one selected and compared.</summary>
    public void OpenStash(StashItem? item)
    {
        if (item == null || _owner.Session is not { } session || !_items.Contains(item))
            return;
        ListSelection = item;
        if (!ReferenceEquals(_shown, item) || _page != StashPage.Detail)
        {
            Shown = item;
            Files = [];
            SelectedFile = null;
            LoadFiles(session, item);
        }
        Navigate(StashPage.Detail, StashNavigation.Open);
    }

    /// <summary>Esc, Backspace, Alt+Left or the back button: from a stash to the list, from the list to Changes.</summary>
    public void Back()
    {
        switch (_page)
        {
            case StashPage.Detail:
                LeaveDetail();
                Navigate(StashPage.List, StashNavigation.Back);
                break;
            case StashPage.List:
                Navigate(StashPage.None, StashNavigation.Back);
                break;
        }
    }

    /// <summary>Back to the Changes lists (after Apply, or when the list became empty).</summary>
    public void Close()
    {
        if (_page == StashPage.None)
            return;
        LeaveDetail();
        Navigate(StashPage.None, StashNavigation.Close);
    }

    private void LeaveDetail()
    {
        _filesRead.Cancel();
        EndFilesOperation();
        IsLoadingFiles = false;
        Shown = null;
        Files = [];
        SelectedFile = null;
        FilesState.ShowContent();
    }

    private void Navigate(StashPage page, StashNavigation how)
    {
        _lastNavigation = how;
        if (page != StashPage.Detail)
            Comparison.Clear(ListPlaceholder);
        Page = page;
        // The Changes comparison was left alone while the stash pane covered it: show it current again.
        if (page == StashPage.None && _owner.View == WorkspaceView.Changes)
            _owner.Changes.Reveal();
    }

    /// <summary>The Changes view became visible again with the stash pane open: revalidates the shown comparison.</summary>
    internal void Reveal()
    {
        if (_selectedFile != null)
            ShowFile(_selectedFile);
    }

    // ------------------------------------------------------------------ reading the list

    /// <summary>A checkout opened: back to its Changes lists; another repository's rows go at once (the list is read next).</summary>
    internal void Opened(WorkspaceSession session)
    {
        Close();
        if (!PathKeys.Same(_itemsRepository, session.Location.CommonDirectory))
        {
            _listRead.Cancel();
            EndListOperation();
            ListSelection = null;
            Items = [];
        }
    }

    /// <summary>The open checkout was closed: no list, no stash.</summary>
    internal void Reset()
    {
        _listRead.Cancel();
        EndListOperation();
        Close();
        ListSelection = null;
        Items = [];
        _itemsRepository = null;
    }

    /// <summary>Reads the list (latest request wins). An unchanged stamp reuses the cached list without starting Git.</summary>
    internal void Read(WorkspaceSession session)
    {
        var ticket = _listRead.Begin();
        var location = session.Location;
        var repository = location.CommonDirectory;
        var cached = _cache;
        EndListOperation();
        var operation = _listOperation = _owner.Operations.Start("Reading stashes…", OperationOptions.BackgroundRead);
        operation.Token.Register(() => _ui.Post(() =>
        {
            if (!ReferenceEquals(_listOperation, operation))
                return;
            _listRead.Cancel();
            EndListOperation(cancelled: true);
        }));
        _ = Task.Run(async () =>
        {
            try
            {
                IReadOnlyList<StashEntry> entries;
                string? stamp = null;
                if (location.IsBare)
                    entries = [];
                else
                {
                    // The stamp first: a change during the read makes the next comparison differ.
                    stamp = session.Git.ReadStashStamp(location);
                    entries = cached is { } known && PathKeys.Same(known.Repository, repository) && known.Stamp == stamp
                        ? known.Entries
                        : await session.Git.ListStashesAsync(location, OffUiCancellation.From(ticket.Token)).ConfigureAwait(false);
                }
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    EndListOperation();
                    if (_owner.Session is not { } current || !PathKeys.Same(current.Location.CommonDirectory, repository))
                        return;
                    if (stamp != null)
                        _cache = (repository, stamp, entries);
                    _itemsRepository = repository;
                    Apply(entries, current);
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (OperationTracker.IsReportable(ex) || ex is ObjectDisposedException)
            {
                // The previous list stays; the next refresh asks again. A background read does not raise an error.
                _ui.Post(() =>
                {
                    if (ticket.IsCurrent)
                        EndListOperation();
                });
            }
        }, ticket.Token);
    }

    private void Apply(IReadOnlyList<StashEntry> entries, WorkspaceSession session)
    {
        var branch = session.Status.Branch;
        var now = _owner.Time.GetLocalNow();
        var shown = _items.ToDictionary(item => item.Entry.Id, StringComparer.Ordinal);
        var items = entries.Select(entry => shown.TryGetValue(entry.Id, out var existing) && existing.SameAs(entry, branch)
            ? existing : new StashItem(entry, branch, now)).ToArray();
        // Taken first: a list bound to the selection clears it when its rows are replaced.
        var highlighted = _listSelection?.Entry.Id;
        if (items.Length != _items.Count || !items.SequenceEqual(_items))
            Items = items;

        // The open stash and the highlighted row follow their commit, wherever it moved in the list.
        if (highlighted != null)
            ListSelection = items.FirstOrDefault(item => item.Entry.Id == highlighted) ?? items.FirstOrDefault();
        if (_shown != null)
        {
            if (items.FirstOrDefault(item => item.Entry.Id == _shown.Entry.Id) is { } same)
                Shown = same;
            else if (_page == StashPage.Detail)
            {
                // Dropped elsewhere (a terminal, another window): back to the list.
                LeaveDetail();
                Navigate(StashPage.List, StashNavigation.Back);
            }
        }
        if (_page != StashPage.None && items.Length == 0)
            Close();
        ListApplied?.Invoke();
    }

    private void EndListOperation(bool cancelled = false)
    {
        var operation = _listOperation;
        _listOperation = null;
        if (cancelled) operation?.Cancelled(); else operation?.Complete();
    }

    // ------------------------------------------------------------------ one stash: files and comparison

    public IReadOnlyList<FileItem> Files
    {
        get => _fileItems;
        private set { if (Set(ref _fileItems, value)) Raise(nameof(FilesSummary)); }
    }

    public FileItem? SelectedFile { get => _selectedFile; private set => Set(ref _selectedFile, value); }

    public bool IsLoadingFiles { get => _isLoadingFiles; private set => Set(ref _isLoadingFiles, value); }

    /// <summary>"3 changed files".</summary>
    public string FilesSummary => _fileItems.Count == 1 ? "1 changed file" : $"{_fileItems.Count:N0} changed files";

    /// <summary>The Core file behind a row of <see cref="Files"/> (tracked change or untracked file).</summary>
    public StashFile? FileOf(FileItem item) => _fileMap.GetValueOrDefault(item);

    public void SelectFile(FileItem? file)
    {
        SelectedFile = file;
        if (file == null)
        {
            Comparison.Clear(FilePlaceholder);
            return;
        }
        ShowFile(file);
    }

    public DiffRequest? RequestFor(FileItem file) =>
        _owner.Session is { } session && _shown is { } stash && _fileMap.TryGetValue(file, out var stashFile)
            ? GitRepository.StashDiffRequest(session.Location, stash.Entry, stashFile)
            : null;

    private void ShowFile(FileItem file)
    {
        if (_owner.Session is { } session && RequestFor(file) is { } request)
            Comparison.Show(session.Git, session.Location, request, session.Status.Head);
    }

    private void LoadFiles(WorkspaceSession session, StashItem item)
    {
        var key = (session.Location.CommonDirectory, item.Entry.Id);
        if (_files.TryGet(key, out var cached))
        {
            _filesRead.Cancel();
            EndFilesOperation();
            ApplyFiles(cached);
            return;
        }
        var ticket = _filesRead.Begin();
        IsLoadingFiles = true;
        FilesState.ShowLoading("Reading the stash's files…");
        Comparison.Clear(FilePlaceholder);
        EndFilesOperation();
        var operation = _filesOperation = _owner.Operations.Start("Reading the files in this stash…", OperationOptions.BackgroundRead);
        operation.Token.Register(() => _ui.Post(() =>
        {
            if (!ticket.IsCurrent || !ReferenceEquals(_filesOperation, operation))
                return;
            _filesRead.Cancel();
            IsLoadingFiles = false;
            FilesState.ShowEmpty("Reading the stash's files was cancelled", "Try again", new RelayCommand(RetryFiles));
            EndFilesOperation(cancelled: true);
        }));
        var entry = item.Entry;
        _ = Task.Run(async () =>
        {
            try
            {
                var files = (await session.Git.StashChangesAsync(session.Location, entry, OffUiCancellation.From(ticket.Token))
                    .ConfigureAwait(false)).ToArray();
                _files.Set(key, files);
                _ui.Post(() =>
                {
                    if (ticket.IsCurrent && _shown?.Entry.Id == entry.Id)
                        ApplyFiles(files);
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
                    FilesState.ShowError($"Unable to read the stash's files. {OperationError.From(ex).Summary}", "Try again",
                        new RelayCommand(RetryFiles));
                    var failed = _filesOperation;
                    _filesOperation = null;
                    failed?.Fail(ex);
                });
            }
        }, ticket.Token);
    }

    private void RetryFiles()
    {
        if (_owner.Session is { } session && _shown is { } item)
            LoadFiles(session, item);
    }

    private void ApplyFiles(StashFile[] files)
    {
        IsLoadingFiles = false;
        EndFilesOperation();
        var map = new Dictionary<FileItem, StashFile>(files.Length, ReferenceEqualityComparer.Instance);
        var items = new FileItem[files.Length];
        for (var index = 0; index < files.Length; index++)
        {
            var file = files[index];
            items[index] = FileItem.FromCommitFile(new CommitFile(file.Path, file.OldPath, file.Code));
            map[items[index]] = file;
        }
        _fileMap = map;
        Files = items;
        if (items.Length == 0)
        {
            FilesState.ShowEmpty("This stash has no file changes");
            Comparison.Clear("This stash has no file changes");
        }
        else
            FilesState.ShowContent();
        FilesApplied?.Invoke();
        if (items.Length > 0)
            SelectFile(items[0]);
    }

    private void EndFilesOperation(bool cancelled = false)
    {
        var operation = _filesOperation;
        _filesOperation = null;
        if (cancelled) operation?.Cancelled(); else operation?.Complete();
    }
}
