using System.Windows.Input;
using SimpleGit.Core;
using SimpleGit.Workspace.Caching;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Workflow;

/// <summary>How a submodule's row reads at a glance (its tag's color).</summary>
public enum SubmoduleStateKind { UpToDate, Attention, Checking, NotInitialized }

/// <summary>
/// A row of the Submodules list: the path, a state tag ("moved +3", "2 changed inside", "up to date", "not initialized",
/// "checking…") and under it the branch or "detached", the checked-out commit and the recorded one ("recorded a1b2c3d4",
/// or "as recorded"). Immutable; the list rebuilds a row when its state changes.
/// </summary>
public sealed class SubmoduleItem
{
    public SubmoduleItem(SubmoduleEntry entry, int? inside, bool checking, (int Ahead, int Behind)? distance)
    {
        Entry = entry;
        InsideCount = inside;
        IsChecking = checking && inside == null;
        Distance = distance;
        var slash = entry.Path.LastIndexOf('/');
        Folder = slash < 0 ? "" : entry.Path[..slash];
        IsMoved = entry is { IsInitialized: true, Head: { } head } && !string.Equals(head, entry.Recorded, StringComparison.OrdinalIgnoreCase);
        (StateText, Kind) = Describe();
        DetailText = !entry.IsInitialized ? $"recorded {Short(entry.Recorded)}"
            : $"{entry.Branch ?? "detached"} · {(entry.Head is { } at ? Short(at) : "unknown commit")} · {(IsMoved ? $"recorded {Short(entry.Recorded)}" : "as recorded")}";
        Tooltip = $"{entry.Path}\n{Sentence()}";
    }

    public SubmoduleEntry Entry { get; }
    public string Path => Entry.Path;
    public string Name => Entry.Name;

    /// <summary>The folders above it ("tools" for "tools/lint"), muted after the name.</summary>
    public string Folder { get; }

    public bool HasFolder => Folder.Length > 0;
    public bool IsInitialized => Entry.IsInitialized;

    /// <summary>Checked out at another commit than the superproject records.</summary>
    public bool IsMoved { get; }

    /// <summary>Changes inside its checkout (status entries), when read.</summary>
    public int? InsideCount { get; }

    public bool IsChecking { get; }

    /// <summary>Commits the checkout has that the recorded commit lacks (ahead), and the reverse (behind), when counted.</summary>
    public (int Ahead, int Behind)? Distance { get; }

    public bool NeedsAttention => IsMoved || InsideCount > 0;

    /// <summary>"moved +3", "moved +3 −1 · 2 inside", "2 changed inside", "up to date", "not initialized", "checking…".</summary>
    public string StateText { get; }

    public SubmoduleStateKind Kind { get; }
    public bool IsAttention => Kind == SubmoduleStateKind.Attention;
    public bool IsNotInitialized => Kind == SubmoduleStateKind.NotInitialized;

    /// <summary>"main · e4f5a6b7 · recorded a1b2c3d4", "detached · 7d6c5b4a · as recorded", "recorded 3b2a190c".</summary>
    public string DetailText { get; }

    public string Tooltip { get; }

    /// <summary>"web in libs, moved, 3 commits ahead, on main".</summary>
    public string AccessibleName => (HasFolder ? $"{Name} in {Folder}" : Name) + $", {StateText.Replace(" · ", ", ", StringComparison.Ordinal)}" +
                                    (Entry.IsInitialized ? Entry.Branch is { } branch ? $", on {branch}" : ", detached" : "");

    public override string ToString() => AccessibleName;

    internal bool SameAs(SubmoduleItem other) =>
        Entry == other.Entry && InsideCount == other.InsideCount && IsChecking == other.IsChecking && Distance == other.Distance;

    internal static string Short(string id) => id.Length > 8 ? id[..8] : id;

    private (string, SubmoduleStateKind) Describe()
    {
        if (!Entry.IsInitialized)
            return ("not initialized", SubmoduleStateKind.NotInitialized);
        var inside = InsideCount is > 0 and var count ? FileItem.InsideCaption(count) : null;
        if (IsMoved)
        {
            var moved = Distance switch
            {
                ( > 0, > 0) and var (ahead, behind) => $"moved +{ahead:N0} −{behind:N0}",
                ( > 0, _) and var (ahead, _) => $"moved +{ahead:N0}",
                (_, > 0) and var (_, behind) => $"moved −{behind:N0}",
                _ => "moved"
            };
            return (inside != null ? $"{moved} · {InsideCount:N0} inside" : moved, SubmoduleStateKind.Attention);
        }
        if (inside != null)
            return (inside, SubmoduleStateKind.Attention);
        if (IsChecking)
            return ("checking…", SubmoduleStateKind.Checking);
        return Entry.Head == null ? ("commit unknown", SubmoduleStateKind.Checking) : ("up to date", SubmoduleStateKind.UpToDate);
    }

    private string Sentence()
    {
        if (!Entry.IsInitialized)
            return $"Not initialized: its files are not checked out. The superproject records {Short(Entry.Recorded)}.";
        var at = Entry.Head is { } head ? Short(head) : "an unknown commit";
        var where = Entry.Branch is { } branch ? $"on {branch} at {at}" : $"detached at {at}";
        var position = IsMoved
            ? Distance is var (ahead, behind) ? $", {Apart(ahead, behind)} the recorded {Short(Entry.Recorded)}" : $", not at the recorded {Short(Entry.Recorded)}"
            : ", the recorded commit";
        var inside = InsideCount switch
        {
            null => "",
            0 => " No changes inside.",
            1 => " 1 change inside.",
            var count => $" {count:N0} changes inside."
        };
        return $"Checked out {where}{position}.{inside}";
    }

    /// <summary>"3 commits ahead of", "2 commits behind", "3 commits ahead of and 2 behind".</summary>
    internal static string Apart(int ahead, int behind) => (ahead, behind) switch
    {
        ( > 0, > 0) => $"{Commits(ahead)} ahead of and {behind:N0} behind",
        ( > 0, _) => $"{Commits(ahead)} ahead of",
        (_, > 0) => $"{Commits(behind)} behind",
        _ => "the same commit as"
    };

    internal static string Commits(int count) => count == 1 ? "1 commit" : $"{count:N0} commits";
}

/// <summary>One commit named in a submodule's detail: "Recorded" or "Checked out", its short ID, subject and byline.</summary>
public sealed record SubmoduleCommitLine(string Label, string ShortId, string Subject, string Meta)
{
    public string AccessibleName => $"{Label}: {Subject}, {ShortId}, {Meta}";
}

/// <summary>
/// The comparison area for a submodule (a selected submodule row in Changes, or the selected row of the Submodules list):
/// the recorded commit and the checked-out (or staged) commit with their subjects, how many commits apart they are and
/// which, whether the submodule has changes inside, and its actions. The commits are read on demand, off the UI thread,
/// and cached by the two commit IDs. UI thread.
/// </summary>
public sealed class SubmoduleDetail : ObservableObject
{
    private string _name = "";
    private string _pathText = "";
    private string _subtitle = "";
    private string _rangeText = "";
    private string _summary = "";
    private SubmoduleCommitLine? _from;
    private SubmoduleCommitLine? _to;
    private string _distanceText = "";
    private IReadOnlyList<CommitItem> _commits = [];
    private string _moreText = "";
    private string _insideText = "";
    private string _warning = "";
    private string _loadingText = "";
    private bool _showStagePointer;
    private bool _showCheckOutRecorded;
    private bool _showPullLatest;
    private bool _showInitialize;
    private bool _showOpen;

    /// <summary>The folder name ("web").</summary>
    public string Name { get => _name; internal set => Set(ref _name, value); }

    /// <summary>The path in the superproject when it has folders ("libs/web"), else empty.</summary>
    public string PathText { get => _pathText; internal set => Set(ref _pathText, value); }

    /// <summary>"submodule at libs/web · https://example.com/acme/web.git".</summary>
    public string Subtitle { get => _subtitle; internal set => Set(ref _subtitle, value); }

    /// <summary>"a1b2c3d4 → e4f5a6b7" when the two commits differ.</summary>
    public string RangeText { get => _rangeText; internal set { if (Set(ref _rangeText, value)) Raise(nameof(HasRange)); } }

    public bool HasRange => _rangeText.Length > 0;

    /// <summary>One sentence: what the superproject records and what is checked out, or why nothing is.</summary>
    public string Summary { get => _summary; internal set => Set(ref _summary, value); }

    public SubmoduleCommitLine? From { get => _from; internal set { if (Set(ref _from, value)) Raise(nameof(HasFrom)); } }
    public bool HasFrom => _from != null;
    public SubmoduleCommitLine? To { get => _to; internal set { if (Set(ref _to, value)) Raise(nameof(HasTo)); } }
    public bool HasTo => _to != null;

    /// <summary>"3 commits ahead of the recorded commit:" above <see cref="Commits"/>.</summary>
    public string DistanceText { get => _distanceText; internal set { if (Set(ref _distanceText, value)) Raise(nameof(HasDistance)); } }
    public bool HasDistance => _distanceText.Length > 0;

    /// <summary>The commits between the two, newest first (those ahead, then those behind), up to <see cref="SubmodulesWorkflow.CommitLimit"/> of each.</summary>
    public IReadOnlyList<CommitItem> Commits { get => _commits; internal set { if (Set(ref _commits, value)) Raise(nameof(HasCommits)); } }
    public bool HasCommits => _commits.Count > 0;

    /// <summary>"and 12 more" under the commits.</summary>
    public string MoreText { get => _moreText; internal set { if (Set(ref _moreText, value)) Raise(nameof(HasMore)); } }
    public bool HasMore => _moreText.Length > 0;

    /// <summary>"2 changes inside: open web to commit them there.", "No changes inside.", "Checking for changes inside…".</summary>
    public string InsideText { get => _insideText; internal set { if (Set(ref _insideText, value)) Raise(nameof(HasInside)); } }
    public bool HasInside => _insideText.Length > 0;

    /// <summary>A commit others cannot fetch, or one the submodule lacks (amber note), else empty.</summary>
    public string Warning { get => _warning; internal set { if (Set(ref _warning, value)) Raise(nameof(HasWarning)); } }
    public bool HasWarning => _warning.Length > 0;

    /// <summary>"Reading commits…" once a read has taken 150 ms.</summary>
    public string LoadingText { get => _loadingText; internal set { if (Set(ref _loadingText, value)) Raise(nameof(IsLoading)); } }
    public bool IsLoading => _loadingText.Length > 0;

    public bool ShowStagePointer { get => _showStagePointer; internal set => Set(ref _showStagePointer, value); }
    public bool ShowCheckOutRecorded { get => _showCheckOutRecorded; internal set => Set(ref _showCheckOutRecorded, value); }
    public bool ShowPullLatest { get => _showPullLatest; internal set => Set(ref _showPullLatest, value); }
    public bool ShowInitialize { get => _showInitialize; internal set => Set(ref _showInitialize, value); }
    public bool ShowOpen
    {
        get => _showOpen;
        internal set
        {
            if (!Set(ref _showOpen, value))
                return;
            Raise(nameof(ShowOpenFirst));
            Raise(nameof(ShowOpenAfterStage));
        }
    }

    /// <summary>Which shown button is the primary one: Stage the new pointer in Changes, Open in the list (or with nothing to stage).</summary>
    public bool StagePointerIsPrimary { get => _stagePrimary; internal set => Set(ref _stagePrimary, value); }

    public bool OpenIsPrimary
    {
        get => _openPrimary;
        internal set
        {
            if (!Set(ref _openPrimary, value))
                return;
            Raise(nameof(ShowOpenFirst));
            Raise(nameof(ShowOpenAfterStage));
        }
    }

    /// <summary>Open leads the actions when it is the primary one, else it follows Stage the new pointer.</summary>
    public bool ShowOpenFirst => _showOpen && _openPrimary;

    public bool ShowOpenAfterStage => _showOpen && !_openPrimary;

    private bool _stagePrimary;
    private bool _openPrimary;
    private string _checkOutRecordedText = "";
    private string _pullLatestText = "";

    /// <summary>"Check out the recorded a1b2c3d4".</summary>
    public string CheckOutRecordedText { get => _checkOutRecordedText; internal set => Set(ref _checkOutRecordedText, value); }

    /// <summary>"Pull latest from main" (the branch <c>.gitmodules</c> names), or "Pull latest".</summary>
    public string PullLatestText { get => _pullLatestText; internal set => Set(ref _pullLatestText, value); }
}

/// <summary>
/// The open checkout's submodules as sub-repositories: the "Submodules" row under the Changes lists, the Submodules list
/// (in place of the lists, like the stash list), and the detail shown in the comparison area for a selected submodule
/// (a Changes row or a list row). The list itself comes from files after every status read (<see cref="GitRepository.ListSubmodules"/>,
/// no Git process); "changed inside" comes from <see cref="SubmoduleScan"/>. Git runs only on demand: the list's distances
/// ("moved +3") and <c>.gitmodules</c> when the list is open, and a detail's commits when it is shown; both are cached by
/// their inputs (commit IDs, the file's stamp). UI thread.
/// </summary>
public sealed class SubmodulesWorkflow : ObservableObject
{
    /// <summary>Commits listed on each side in a detail.</summary>
    public const int CommitLimit = 10;

    /// <summary>Distances counted at the same time while the list is open.</summary>
    public const int Parallel = 2;

    public const string ListPlaceholder = "Select a submodule";

    private readonly WorkspaceController _owner;
    private readonly IUiDispatcher _ui;
    private readonly LatestRequest _detailRead = new();
    private readonly LatestRequest _declarationsRead = new();
    private readonly LruCache<(string Repository, string From, string To), SubmoduleCommits> _commits =
        new(64, 4L * 1024 * 1024, commits => 512 + 256L * (commits.AheadCommits.Count + commits.BehindCommits.Count));
    private readonly LruCache<(string Repository, string From, string To), (int Ahead, int Behind)?> _distances = new(512);
    private readonly LruCache<(string Repository, string Head), int> _unreferenced = new(64);
    private readonly HashSet<(string, string, string)> _counting = [];
    private CancellationTokenSource _lifetime = new();
    private SemaphoreSlim _slots = new(Parallel, Parallel);
    private string? _checkout;
    private IReadOnlyList<SubmoduleEntry> _entries = [];
    private IReadOnlyList<SubmoduleItem> _items = [];
    private (string Path, string Stamp, IReadOnlyList<SubmoduleDeclaration> Items)? _declarations;
    private bool _isOpen;
    private SubmoduleItem? _listSelection;
    private FileItem? _row;
    private bool _detailVisible;
    private (string Repository, string From, string To)? _detailKey;

    internal SubmodulesWorkflow(WorkspaceController owner, IUiDispatcher ui)
    {
        _owner = owner;
        _ui = ui;
        OpenListCommand = new RelayCommand(OpenList);
        BackCommand = new RelayCommand(Close);
    }

    /// <summary>The detail the comparison area shows for a submodule.</summary>
    public SubmoduleDetail Detail { get; } = new();

    public ICommand OpenListCommand { get; }
    public ICommand BackCommand { get; }

    /// <summary>Raised when the detail's subject changed (the submodule commands re-evaluate).</summary>
    public event Action? TargetChanged;

    /// <summary>Raised after the list's rows were rebuilt.</summary>
    public event Action? ListApplied;

    /// <summary>Distance reads started so far (tests, self-checks).</summary>
    public int DistanceReads { get; private set; }

    /// <summary>Detail reads started so far (tests, self-checks).</summary>
    public int DetailReads { get; private set; }

    // ------------------------------------------------------------------ the row under the Changes lists

    /// <summary>Needs attention first (moved or changed inside), then the rest, each by path.</summary>
    public IReadOnlyList<SubmoduleItem> Items
    {
        get => _items;
        private set
        {
            if (!Set(ref _items, value))
                return;
            Raise(nameof(Count));
            Raise(nameof(HasSubmodules));
            Raise(nameof(NotInitialized));
            Raise(nameof(RowCaption));
            Raise(nameof(HasRowCaption));
            Raise(nameof(RowAccessibleName));
            Raise(nameof(RowTooltip));
            Raise(nameof(CanInitializeAll));
        }
    }

    /// <summary>The submodules as the index lists them, from the last status read.</summary>
    public IReadOnlyList<SubmoduleEntry> Entries => _entries;

    public int Count => _items.Count;
    public bool HasSubmodules => _items.Count > 0;
    public int NotInitialized => _items.Count(item => !item.IsInitialized);
    public bool CanInitializeAll => NotInitialized > 0;

    /// <summary>"1 not initialized" (accent, before the row's chevron), or empty.</summary>
    public string RowCaption => NotInitialized is var count and > 0 ? $"{count:N0} not initialized" : "";
    public bool HasRowCaption => NotInitialized > 0;

    /// <summary>"Submodules, 4, 1 not initialized".</summary>
    public string RowAccessibleName => HasRowCaption ? $"Submodules, {Count:N0}, {RowCaption}" : $"Submodules, {Count:N0}";

    public string RowTooltip => Count == 1 ? "Show the submodule of this checkout" : $"Show the {Count:N0} submodules of this checkout";

    // ------------------------------------------------------------------ the list page

    /// <summary>The Submodules list is shown instead of the Changes lists.</summary>
    public bool IsOpen
    {
        get => _isOpen;
        private set
        {
            if (Set(ref _isOpen, value))
                UpdateDetail();
        }
    }

    /// <summary>The highlighted row of the list; its detail is shown in the comparison area.</summary>
    public SubmoduleItem? ListSelection
    {
        get => _listSelection;
        set
        {
            if (!Set(ref _listSelection, value))
                return;
            if (_isOpen)
                UpdateDetail();
        }
    }

    /// <summary>The comparison area shows <see cref="Detail"/> instead of a file comparison.</summary>
    public bool DetailVisible { get => _detailVisible; private set => Set(ref _detailVisible, value); }

    /// <summary>The submodule the detail shows (its entry as last listed), or null.</summary>
    public SubmoduleEntry? Target { get; private set; }

    /// <summary>The Changes row the detail shows (a selected submodule row), or null for a list row.</summary>
    public FileItem? TargetRow => _isOpen ? null : _row;

    /// <summary>The detail's commits as last read (null while reading or for an uninitialized submodule).</summary>
    public SubmoduleCommits? TargetCommits { get; private set; }

    /// <summary>The detached checkout's commits on no branch, when the detail read them (the checkout guard).</summary>
    public int? TargetUnreferenced { get; private set; }

    /// <summary>Shows the list (the row under the Changes lists), in the Changes tab.</summary>
    public void OpenList()
    {
        if (!HasSubmodules || _owner.Session is not { Location.IsBare: false })
            return;
        if (_owner.Stashes.IsOpen)
            _owner.Stashes.Close();
        // The user chose the list: a clean checkout's switch to History, still pending, does not take it away.
        _owner.Changes.KeepView();
        if (_owner.View != WorkspaceView.Changes)
            _owner.SetView(WorkspaceView.Changes);
        if (_listSelection == null || !_items.Contains(_listSelection))
            ListSelection = _items.FirstOrDefault();
        IsOpen = true;
        ReadDeclarations();
        CountDistances();
    }

    /// <summary>Esc, Backspace, Alt+Left or the back button: back to the Changes lists.</summary>
    public void Close()
    {
        if (!_isOpen)
            return;
        IsOpen = false;
        if (_owner.View == WorkspaceView.Changes)
            _owner.Changes.Reveal();
    }

    /// <summary>Selects the row of <paramref name="path"/> in the list (after returning from a submodule).</summary>
    public void SelectInList(string path)
    {
        if (_items.FirstOrDefault(item => item.Path == path) is { } item)
            ListSelection = item;
    }

    // ------------------------------------------------------------------ after each status read

    /// <summary>The checkout's submodules as listed with the status (worker, files only); rows and the detail follow.</summary>
    internal void Apply(WorkspaceSession session, IReadOnlyList<SubmoduleEntry> entries)
    {
        if (_checkout == null || !PathKeys.Same(_checkout, session.Location.GitDirectory))
        {
            Reset();
            _checkout = session.Location.GitDirectory;
        }
        _entries = entries;
        Rebuild();
        if (_isOpen && _items.Count == 0)
            Close();
        if (_isOpen)
            CountDistances();
        UpdateDetail();
    }

    /// <summary>Another checkout, or none: the list closes and the reads stop.</summary>
    internal void Reset()
    {
        _lifetime.Cancel();
        _lifetime = new CancellationTokenSource();
        _slots = new SemaphoreSlim(Parallel, Parallel);
        _counting.Clear();
        _detailRead.Cancel();
        _declarationsRead.Cancel();
        _declarationsReading = null;
        _checkout = null;
        _entries = [];
        _row = null;
        _declarations = null;
        ListSelection = null;
        IsOpen = false;
        Items = [];
        UpdateDetail();
    }

    /// <summary>F5: what can change without a commit ID changing (a push, a new branch) is read again.</summary>
    internal void Forget()
    {
        _commits.Clear();
        _unreferenced.Clear();
        _detailKey = null;
    }

    /// <summary>"Changed inside" answers arrived (<see cref="SubmoduleScan"/>).</summary>
    internal void InsideChanged()
    {
        if (_entries.Count == 0)
            return;
        Rebuild();
        if (DetailVisible && Target != null)
            ApplyInside(Target);
    }

    /// <summary>The Changes selection changed or the Changes comparison was revealed: a submodule row shows its detail.</summary>
    internal void ShowRow(FileItem? row)
    {
        _row = row is { IsSubmodule: true } ? row : null;
        if (!_isOpen)
            UpdateDetail();
    }

    /// <summary>The view, the stash pane or the list changed: whether the detail is what the comparison area shows.</summary>
    internal void ViewChanged() => UpdateDetail();

    private void Rebuild()
    {
        var location = _owner.Session?.Location;
        var counts = location != null ? _owner.Submodules.InsideCountsFor(location) : null;
        var status = _owner.Session?.Status;
        var byPath = _items.ToDictionary(item => item.Path, StringComparer.Ordinal);
        var items = _entries.Select(entry =>
        {
            int? inside = counts != null && counts.TryGetValue(entry.Path, out var count) ? count
                : status is { SubmoduleContent: true } && status.Changes.Any(change => change.Path == entry.Path && change.ChangedInside) ? 1
                : status is { SubmoduleContent: true } ? 0 : null;
            var checking = entry.IsInitialized && inside == null && status is { SubmoduleContent: false };
            var distance = DistanceOf(entry);
            var item = new SubmoduleItem(entry, inside, checking, distance);
            return byPath.TryGetValue(entry.Path, out var shown) && shown.SameAs(item) ? shown : item;
        }).OrderBy(item => item.NeedsAttention ? 0 : 1).ThenBy(item => item.Path, StringComparer.Ordinal).ToArray();
        var highlighted = _listSelection?.Path;
        if (items.Length != _items.Count || !items.SequenceEqual(_items))
            Items = items;
        if (highlighted != null)
            ListSelection = items.FirstOrDefault(item => item.Path == highlighted) ?? items.FirstOrDefault();
        ListApplied?.Invoke();
    }

    private (int Ahead, int Behind)? DistanceOf(SubmoduleEntry entry) =>
        entry is { GitDirectory: { } repository, Head: { } head } && head != entry.Recorded &&
        _distances.TryGet((repository, entry.Recorded, head), out var distance) ? distance : null;

    // ------------------------------------------------------------------ on demand: distances and .gitmodules

    /// <summary>The open list counts how far each moved submodule is from its recorded commit (once per pair of commits).</summary>
    private void CountDistances()
    {
        if (_owner.Session is not { } session)
            return;
        foreach (var entry in _entries)
        {
            if (entry is not { GitDirectory: { } repository, Head: { } head } || head == entry.Recorded)
                continue;
            var key = (repository, entry.Recorded, head);
            if (_distances.TryGet(key, out _) || !_counting.Add(key))
                continue;
            DistanceReads++;
            var slots = _slots;
            var token = _lifetime.Token;
            var directory = entry.Directory;
            var recorded = entry.Recorded;
            _ = Task.Run(async () =>
            {
                (int Ahead, int Behind)? distance = null;
                try
                {
                    await slots.WaitAsync(token).ConfigureAwait(false);
                    try { distance = await session.Git.CountSubmoduleDistanceAsync(directory, recorded, head, token).ConfigureAwait(false); }
                    finally { slots.Release(); }
                }
                catch (OperationCanceledException) { return; }
                catch (Exception ex) when (OperationTracker.IsReportable(ex) || ex is ObjectDisposedException or ArgumentException) { }
                _ui.Post(() =>
                {
                    if (token.IsCancellationRequested)
                        return;
                    _counting.Remove(key);
                    _distances.Set(key, distance);
                    Rebuild();
                });
            }, CancellationToken.None);
        }
    }

    /// <summary>URLs and branches from <c>.gitmodules</c>, read when the list opens and kept while the file is unchanged.</summary>
    private void ReadDeclarations()
    {
        if (_owner.Session is not { Location.WorktreePath: { } worktree } session)
            return;
        // One read at a time for the checkout: every detail shown asks, the first read answers them all.
        if (_declarationsReading is { } reading && PathKeys.Same(reading, worktree))
            return;
        _declarationsReading = worktree;
        var ticket = _declarationsRead.Begin();
        var known = _declarations;
        _ = Task.Run(async () =>
        {
            try
            {
                var file = Path.Combine(worktree, ".gitmodules");
                var info = new FileInfo(file);
                var stamp = info.Exists ? $"{info.Length}:{info.LastWriteTimeUtc.Ticks}" : "-";
                if (known is { } cached && PathKeys.Same(cached.Path, file) && cached.Stamp == stamp)
                {
                    _ui.Post(() =>
                    {
                        if (ticket.IsCurrent)
                            _declarationsReading = null;
                    });
                    return;
                }
                var declarations = await session.Git.ReadSubmoduleDeclarationsAsync(session.Location, ticket.Token).ConfigureAwait(false);
                _ui.Post(() =>
                {
                    if (!ticket.IsCurrent)
                        return;
                    _declarationsReading = null;
                    _declarations = (file, stamp, declarations);
                    if (DetailVisible && Target != null)
                    {
                        ApplyHeader(Target);
                        Detail.PullLatestText = DeclarationOf(Target.Path)?.Branch is { Length: > 0 } branch && branch != "."
                            ? $"Pull latest from {branch}" : "Pull latest";
                    }
                    TargetChanged?.Invoke();
                });
            }
            catch (OperationCanceledException) { }
            catch (Exception ex) when (OperationTracker.IsReportable(ex))
            {
                _ui.Post(() =>
                {
                    if (ticket.IsCurrent)
                        _declarationsReading = null;
                });
            }
        }, ticket.Token);
    }

    /// <summary>The checkout whose <c>.gitmodules</c> is being read, or null.</summary>
    private string? _declarationsReading;

    /// <summary>What <c>.gitmodules</c> declares for <paramref name="path"/>, when read.</summary>
    public SubmoduleDeclaration? DeclarationOf(string path) =>
        _declarations?.Items.FirstOrDefault(item => item.Path == path);

    // ------------------------------------------------------------------ the detail

    private void UpdateDetail()
    {
        var changes = _owner.View == WorkspaceView.Changes && !_owner.Stashes.IsOpen && _owner.Session != null;
        SubmoduleEntry? target = null;
        if (changes && _isOpen)
            target = _listSelection?.Entry;
        else if (changes && _row is { } row)
            target = _entries.FirstOrDefault(entry => entry.Path == row.Path) ?? Orphan(row);
        var visible = changes && (_isOpen || _row != null);
        var changed = !Equals(target, Target) || visible != DetailVisible;
        Target = target;
        DetailVisible = visible;
        if (visible)
            Show(target);
        else
        {
            _detailRead.Cancel();
            _detailKey = null;
        }
        if (changed)
            TargetChanged?.Invoke();
    }

    /// <summary>A submodule row whose path the index no longer lists (removed): shown from the row alone.</summary>
    private static SubmoduleEntry? Orphan(FileItem row) =>
        row.Change is { } change ? new SubmoduleEntry(row.Path, change.IndexObject ?? change.HeadObject ?? "", "", null, null, null, null) : null;

    private void Show(SubmoduleEntry? entry)
    {
        if (entry == null)
        {
            _detailRead.Cancel();
            _detailKey = null;
            Clear(ListPlaceholder);
            return;
        }
        ApplyHeader(entry);
        var (from, to, staged) = Range(entry);
        // One action set for the submodule wherever it shows (a Changes row or the list): what it allows follows its state,
        // the checked-out commit against the one the index records. Only the primary button follows the place.
        var moved = entry is { IsInitialized: true, Head: { } head } && !string.Equals(head, entry.Recorded, StringComparison.OrdinalIgnoreCase);
        Detail.ShowStagePointer = moved;
        Detail.ShowCheckOutRecorded = moved;
        Detail.ShowPullLatest = entry.IsInitialized;
        Detail.ShowInitialize = !entry.IsInitialized && entry.Directory.Length > 0;
        Detail.ShowOpen = entry.IsInitialized;
        // The branch Pull latest follows and the URL come from .gitmodules, read once per file stamp.
        if (entry.IsInitialized)
            ReadDeclarations();
        Detail.CheckOutRecordedText = $"Check out the recorded {SubmoduleItem.Short(entry.Recorded)}";
        Detail.PullLatestText = DeclarationOf(entry.Path)?.Branch is { Length: > 0 } branch && branch != "." ? $"Pull latest from {branch}" : "Pull latest";
        Detail.StagePointerIsPrimary = !_isOpen && Detail.ShowStagePointer;
        Detail.OpenIsPrimary = !Detail.StagePointerIsPrimary;
        ApplyInside(entry);
        if (!entry.IsInitialized)
        {
            _detailRead.Cancel();
            _detailKey = null;
            TargetCommits = null;
            Detail.RangeText = "";
            Detail.From = Detail.To = null;
            Detail.DistanceText = Detail.MoreText = Detail.Warning = Detail.LoadingText = "";
            Detail.Commits = [];
            Detail.Summary = entry.Directory.Length == 0
                ? $"{entry.Name} is no longer in the index: committing removes the submodule."
                : $"Not initialized: {entry.Name}'s files are not checked out. Initialize clones it and checks out the recorded commit {SubmoduleItem.Short(entry.Recorded)}.";
            return;
        }
        if (from == null || to == null || entry.GitDirectory is not { } repository)
        {
            _detailRead.Cancel();
            _detailKey = null;
            TargetCommits = null;
            Detail.RangeText = "";
            Detail.From = Detail.To = null;
            Detail.DistanceText = Detail.MoreText = Detail.LoadingText = Detail.Warning = "";
            Detail.Commits = [];
            Detail.Summary = to == null
                ? $"{entry.Name}'s checked-out commit could not be read from its files. Open it to see its history."
                : staged ? $"The staged commit adds {entry.Name} as a submodule at {SubmoduleItem.Short(to)}."
                : $"{entry.Name} is checked out at {SubmoduleItem.Short(to)}.";
            return;
        }
        Detail.RangeText = string.Equals(from, to, StringComparison.OrdinalIgnoreCase) ? "" : $"{SubmoduleItem.Short(from)} → {SubmoduleItem.Short(to)}";
        var key = (repository, from, to);
        if (_detailKey == key)
            return;
        _detailKey = key;
        if (_commits.TryGet(key, out var cached) && (!NeedsUnreferenced(entry, staged) || _unreferenced.TryGet((repository, to), out _)))
        {
            _detailRead.Cancel();
            ApplyCommits(entry, cached, staged);
            return;
        }
        Read(entry, key, staged);
    }

    /// <summary>The two commits compared: the index's and the checkout's, or for a staged row HEAD's and the index's.</summary>
    private (string? From, string? To, bool Staged) Range(SubmoduleEntry entry)
    {
        if (TargetRow is { Staged: true, Change: { } staged })
            return (staged.HeadObject, staged.IndexObject, true);
        return (entry.Recorded.Length > 0 ? entry.Recorded : null, entry.Head, false);
    }

    private static bool NeedsUnreferenced(SubmoduleEntry entry, bool staged) =>
        !staged && entry is { Branch: null, Head: { } head } && !string.Equals(head, entry.Recorded, StringComparison.OrdinalIgnoreCase);

    private void Read(SubmoduleEntry entry, (string Repository, string From, string To) key, bool staged)
    {
        if (_owner.Session is not { } session)
            return;
        var ticket = _detailRead.Begin();
        DetailReads++;
        TargetCommits = null;
        TargetUnreferenced = null;
        Detail.From = Detail.To = null;
        Detail.Commits = [];
        Detail.DistanceText = Detail.MoreText = Detail.Warning = "";
        Detail.Summary = "";
        // The loading line appears only for a read longer than 150 ms (no flash).
        var timer = _owner.Time.CreateTimer(_ => _ui.Post(() =>
        {
            if (ticket.IsCurrent && TargetCommits == null)
                Detail.LoadingText = "Reading commits…";
        }), null, TimeSpan.FromMilliseconds(150), Timeout.InfiniteTimeSpan);
        var unreferenced = NeedsUnreferenced(entry, staged);
        _ = Task.Run(async () =>
        {
            try
            {
                var commits = _commits.TryGet(key, out var known) ? known
                    : await session.Git.CompareSubmoduleCommitsAsync(entry.Directory, key.From, key.To, CommitLimit, ticket.Token).ConfigureAwait(false);
                var loose = unreferenced ? await session.Git.CountUnreferencedCommitsAsync(entry, ticket.Token).ConfigureAwait(false) : 0;
                _ui.Post(() =>
                {
                    timer.Dispose();
                    _commits.Set(key, commits);
                    if (commits.IsComparable)
                        _distances.Set(key, (commits.Ahead, commits.Behind));
                    if (unreferenced)
                        _unreferenced.Set((key.Repository, key.To), loose);
                    if (!ticket.IsCurrent)
                        return;
                    ApplyCommits(entry, commits, staged);
                    Rebuild();
                });
            }
            catch (OperationCanceledException) { timer.Dispose(); }
            catch (Exception ex) when (OperationTracker.IsReportable(ex) || ex is ObjectDisposedException or ArgumentException)
            {
                _ui.Post(() =>
                {
                    timer.Dispose();
                    if (!ticket.IsCurrent)
                        return;
                    _detailKey = null;
                    Detail.LoadingText = "";
                    Detail.Summary = $"The commits of {entry.Name} could not be read. {OperationError.From(ex).Summary}";
                });
            }
        }, ticket.Token);
    }

    private void ApplyHeader(SubmoduleEntry entry)
    {
        Detail.Name = entry.Name;
        var slash = entry.Path.LastIndexOf('/');
        Detail.PathText = slash < 0 ? "" : entry.Path;
        var url = DeclarationOf(entry.Path)?.Url;
        Detail.Subtitle = url is { Length: > 0 } ? $"submodule at {entry.Path} · {url}" : $"submodule at {entry.Path}";
    }

    private void ApplyInside(SubmoduleEntry entry)
    {
        if (!entry.IsInitialized)
        {
            Detail.InsideText = "";
            return;
        }
        var location = _owner.Session?.Location;
        var counts = location != null ? _owner.Submodules.InsideCountsFor(location) : null;
        var row = TargetRow ?? _owner.Changes.Unstaged.FirstOrDefault(item => item.Path == entry.Path);
        int? count = counts != null && counts.TryGetValue(entry.Path, out var known) ? known
            : row is { ChangedInside: true } ? row.InsideCount ?? -1
            : _owner.Session?.Status.SubmoduleContent == true ? 0 : null;
        Detail.InsideText = count switch
        {
            null => "Checking for changes inside…",
            0 => "No changes inside.",
            -1 => $"Changes inside: open {entry.Name} to commit them there.",
            1 => $"1 change inside: open {entry.Name} to commit it there.",
            >= SubmoduleScan.InsideLimit => $"More than {SubmoduleScan.InsideLimit:N0} changes inside: open {entry.Name} to commit them there.",
            var many => $"{many:N0} changes inside: open {entry.Name} to commit them there."
        };
    }

    private void ApplyCommits(SubmoduleEntry entry, SubmoduleCommits commits, bool staged)
    {
        TargetCommits = commits;
        TargetUnreferenced = entry.GitDirectory is { } repository && commits.To is { } to && _unreferenced.TryGet((repository, to.Id), out var loose)
            ? loose : null;
        Detail.LoadingText = "";
        var now = _owner.Time.GetLocalNow();
        var fromLabel = staged ? "Last commit records" : "Recorded";
        var toLabel = staged ? "Staged" : "Checked out";
        var same = commits.From != null && commits.To != null && commits.From.Id == commits.To.Id;
        // One commit at both ends: one line says so.
        Detail.From = Line(same ? staged ? "Recorded and staged" : "Recorded and checked out" : fromLabel, commits.From, commits.FromMissing, now);
        Detail.To = same ? null : Line(toLabel, commits.To, commits.ToMissing, now);
        var at = commits.To is { } checkedOut ? checkedOut.ShortId : "?";
        var recorded = commits.From is { } recordedCommit ? recordedCommit.ShortId : "?";
        var name = entry.Name;
        if (!commits.IsComparable)
        {
            Detail.Summary = commits.FromMissing
                ? $"{name} does not have the recorded commit {recorded}: it was not fetched there. Check out the recorded commit fetches it."
                : $"{name} does not have the commit {at}.";
            Detail.DistanceText = Detail.MoreText = "";
            Detail.Commits = [];
            Detail.Warning = "";
            return;
        }
        if (same)
            Detail.Summary = staged ? $"The staged commit is the one the last commit records, {at}."
                : $"{name} is checked out at the recorded commit {at}{(entry.Branch is { } branch ? $", on {branch}" : "")}.";
        else
            Detail.Summary = staged
                ? $"The last commit records {recorded}; the staged commit is {at}, {SubmoduleItem.Apart(commits.Ahead, commits.Behind)} it."
                : $"The superproject records {recorded}; {name} is checked out at {at}{(entry.Branch is { } onBranch ? $" on {onBranch}" : "")}, " +
                  $"{SubmoduleItem.Apart(commits.Ahead, commits.Behind)} the recorded commit.";
        var items = commits.AheadCommits.Concat(commits.BehindCommits).Select(commit => new CommitItem(commit, now)).ToArray();
        Detail.Commits = items;
        Detail.DistanceText = (commits.Ahead, commits.Behind) switch
        {
            (0, 0) => "",
            ( > 0, 0) => $"{SubmoduleItem.Commits(commits.Ahead)} {(staged ? "staged" : "checked out")} that the recorded commit does not have:",
            (0, > 0) => $"{SubmoduleItem.Commits(commits.Behind)} the recorded commit has that {(staged ? "the staged one" : "the checkout")} does not:",
            _ => $"{SubmoduleItem.Commits(commits.Ahead)} only {(staged ? "staged" : "checked out")}, then {commits.Behind:N0} only recorded:"
        };
        var more = Math.Max(0, commits.Ahead - commits.AheadCommits.Count) + Math.Max(0, commits.Behind - commits.BehindCommits.Count);
        Detail.MoreText = more > 0 ? $"and {more:N0} more" : "";
        var warnings = new List<string>(2);
        if (TargetUnreferenced is > 0 and var lost)
            warnings.Add($"{SubmoduleItem.Commits(lost)} checked out in {name} {(lost == 1 ? "is" : "are")} on no branch: checking out the recorded commit leaves {(lost == 1 ? "it" : "them")} behind.");
        if (!same && commits.ToOnRemote == false && commits.Ahead > 0)
            warnings.Add($"{at} is on no remote branch of {name} yet. Push it from {name} before you push a commit that records it, or others can't check it out.");
        Detail.Warning = string.Join(" ", warnings);
    }

    private static SubmoduleCommitLine? Line(string label, Commit? commit, bool missing, DateTimeOffset now)
    {
        if (commit == null)
            return missing ? new SubmoduleCommitLine(label, "", "Not in this submodule's repository (not fetched)", "") : null;
        var item = new CommitItem(commit, now);
        return new SubmoduleCommitLine(label, commit.ShortId, item.Subject, $"{commit.Author} · {item.RelativeDate}");
    }

    private void Clear(string summary)
    {
        TargetCommits = null;
        TargetUnreferenced = null;
        Detail.Name = Detail.PathText = Detail.Subtitle = Detail.RangeText = "";
        Detail.From = Detail.To = null;
        Detail.Commits = [];
        Detail.DistanceText = Detail.MoreText = Detail.InsideText = Detail.Warning = Detail.LoadingText = "";
        Detail.ShowStagePointer = Detail.ShowCheckOutRecorded = Detail.ShowPullLatest = Detail.ShowInitialize = Detail.ShowOpen = false;
        Detail.StagePointerIsPrimary = Detail.OpenIsPrimary = false;
        Detail.Summary = summary;
    }
}
