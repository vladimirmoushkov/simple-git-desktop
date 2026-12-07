using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// Unstaged and staged lists of the open checkout, the selection (one or more files of one section) and the primary
/// file's comparison. Refreshes keep the row objects and the selection when nothing changed; after a stage, unstage,
/// commit or undo the selection moves to the next sensible file. UI thread.
/// </summary>
public sealed class ChangesWorkflow : ObservableObject
{
    private readonly WorkspaceController _owner;
    private IReadOnlyList<FileItem> _unstaged = [];
    private IReadOnlyList<FileItem> _staged = [];
    private ChangeSelection _selection = ChangeSelection.None;
    private Func<IReadOnlyList<FileItem>, IReadOnlyList<FileItem>, ChangeSelection>? _afterWrite;
    private bool _openedClean;

    internal ChangesWorkflow(WorkspaceController owner, IUiDispatcher ui, ComparisonService service)
    {
        _owner = owner;
        Comparison = new ComparisonWorkflow(ui, service, "Select a changed file", owner.Time);
        ListState = new ViewState(ui, owner.Time);
        owner.Opened += OnOpened;
    }

    public IReadOnlyList<FileItem> Unstaged { get => _unstaged; private set { if (Set(ref _unstaged, value)) Raise(nameof(HasUnstaged)); } }
    public IReadOnlyList<FileItem> Staged { get => _staged; private set { if (Set(ref _staged, value)) Raise(nameof(HasStaged)); } }
    public bool HasUnstaged => _unstaged.Count > 0;
    public bool HasStaged => _staged.Count > 0;

    /// <summary>Staged entries in conflict are not in <see cref="Staged"/>; this counts conflicts anywhere.</summary>
    public bool HasConflicts => _unstaged.Any(item => item.IsConflict);

    /// <summary>The selected files of one section; <see cref="Selected"/> is the one whose comparison is shown.</summary>
    public ChangeSelection Selection
    {
        get => _selection;
        private set
        {
            if (_selection.Equals(value))
                return;
            var primaryChanged = !ReferenceEquals(_selection.Primary, value.Primary);
            _selection = value;
            Raise();
            if (primaryChanged)
                Raise(nameof(Selected));
            SelectionChanged?.Invoke();
        }
    }

    public FileItem? Selected => _selection.Primary;
    public ComparisonWorkflow Comparison { get; }
    public int Count => _unstaged.Count + _staged.Count;

    /// <summary>Empty, loading and error message for the lists.</summary>
    public ViewState ListState { get; }

    /// <summary>Raised when <see cref="Selection"/> changes (commands re-evaluate their labels and state).</summary>
    public event Action? SelectionChanged;

    /// <summary>Raised after new lists were applied (open, refresh, or after a write).</summary>
    public event Action? ListsApplied;

    public IReadOnlyList<FileItem> ListOf(ChangeSection section) => section == ChangeSection.Staged ? _staged : _unstaged;

    internal static (FileItem[] Unstaged, FileItem[] Staged) BuildLists(RepositoryStatus status) =>
        (status.Changes.Where(change => change.IsUnstaged).Select(change => FileItem.FromChange(change, staged: false)).ToArray(),
         status.Changes.Where(change => change.IsStaged && !change.IsUnmerged).Select(change => FileItem.FromChange(change, staged: true)).ToArray());

    internal void ShowOpeningState() => ListState.ShowLoading("Reading changes…");

    internal void ShowWelcomeState() => ListState.ShowContent();

    /// <param name="replaced">A different checkout was opened: the previous selection does not carry over.</param>
    internal void Load(FileItem[] unstaged, FileItem[] staged, bool selectFirst, bool replaced)
    {
        var previous = replaced ? ChangeSelection.None : _selection;
        var hadChanges = _unstaged.Count + _staged.Count > 0;
        // Keep the row objects the lists already show when a refresh did not change them (no re-templating).
        if (!replaced)
        {
            unstaged = Reuse(_unstaged, unstaged);
            staged = Reuse(_staged, staged);
        }
        if (!_unstaged.SequenceEqual(unstaged))
            Unstaged = unstaged;
        if (!_staged.SequenceEqual(staged))
            Staged = staged;
        Raise(nameof(Count));
        Raise(nameof(HasConflicts));
        if (unstaged.Length + staged.Length == 0)
            ListState.ShowEmpty("No changes in this checkout");
        else
            ListState.ShowContent();

        var first = ChangeSelection.Single(unstaged.FirstOrDefault() ?? staged.FirstOrDefault());
        ChangeSelection next;
        if (replaced)
        {
            _afterWrite = null;
            next = selectFirst ? first : ChangeSelection.None;
            _openedClean = selectFirst && first.IsEmpty;
        }
        else if (_afterWrite is { } intent)
        {
            _afterWrite = null;
            next = intent(unstaged, staged);
        }
        else if (!previous.IsEmpty)
        {
            next = ChangeSelection.Restore(previous, unstaged, staged);
            if (next.IsEmpty && selectFirst)
                next = first;
        }
        else
            // A selection the user cleared stays cleared; changes appearing in a clean checkout select the first.
            next = selectFirst && !hadChanges ? first : ChangeSelection.None;
        Selection = next;
        ShowSelection();
        ListsApplied?.Invoke();
    }

    /// <summary>Selects one file (or nothing) and shows its comparison.</summary>
    public void Select(FileItem? item) => SetSelection(ChangeSelection.Single(item));

    /// <summary>
    /// The user changed the selection (lists, keyboard, section menu). It wins over any pending automatic selection,
    /// so a choice made while Git is reading is respected.
    /// </summary>
    public void SetSelection(ChangeSelection selection)
    {
        _afterWrite = null;
        _openedClean = false;
        var changed = !ReferenceEquals(selection.Primary, _selection.Primary);
        Selection = selection;
        if (changed)
            ShowSelection();
    }

    public void SelectAll(ChangeSection section) => SetSelection(ChangeSelection.All(section, ListOf(section), _selection));

    public void ClearSelection(ChangeSection section)
    {
        if (_selection.Section == section)
            SetSelection(ChangeSelection.None);
    }

    public void InvertSelection(ChangeSection section) => SetSelection(ChangeSelection.Invert(section, ListOf(section), _selection));

    /// <summary>
    /// The next list update after a write picks the selection with <paramref name="intent"/> (cleared if the user
    /// selects something first).
    /// </summary>
    internal void ExpectAfterWrite(Func<IReadOnlyList<FileItem>, IReadOnlyList<FileItem>, ChangeSelection> intent) => _afterWrite = intent;

    /// <summary>Called when the Changes view becomes visible again: revalidates the shown comparison.</summary>
    public void Reveal() => ShowSelection();

    public DiffRequest? RequestFor(FileItem? item) => _owner.Session is { } session ? RequestFor(item, session.Location) : null;

    internal static DiffRequest? RequestFor(FileItem? item, RepositoryLocation location)
    {
        if (item?.Change is not { } change || location.WorktreePath is not { } directory)
            return null;
        // A conflicted file compares this side (HEAD) with the working file: the conflict markers are added lines.
        var kind = change.IsUnmerged ? DiffKind.Conflict : item.Staged ? DiffKind.Index : change.IsUntracked ? DiffKind.Untracked : DiffKind.Worktree;
        return new DiffRequest(directory, change.Path, change.OldPath, kind);
    }

    /// <summary>The comparison's text while no file is selected (also with no changes at all).</summary>
    public const string ComparisonPlaceholder = "Select a file to compare";

    private void ShowSelection()
    {
        // Hidden behind History or the stash pane: the comparison is revalidated when the lists show again (Reveal).
        if (_owner.View != WorkspaceView.Changes || _owner.Stashes.IsOpen)
            return;
        if (_owner.Session is { } session && RequestFor(Selected) is { } request)
            Comparison.Show(session.Git, session.Location, request, session.Status.Head, Selected?.Conflict);
        else
            // The lists say "No changes in this checkout"; the comparison stays quiet (one muted line, not a repeat).
            Comparison.Clear(ComparisonPlaceholder);
    }

    /// <summary>
    /// A clean checkout opened in Changes shows its tip commit instead (R32: History with the first commit and its first
    /// file), unless the user did something meanwhile.
    /// </summary>
    private void OnOpened()
    {
        if (!_openedClean)
            return;
        _openedClean = false;
        if (_owner.View == WorkspaceView.Changes && _owner.Session?.Status.Head != null && Count == 0)
            _owner.SetView(WorkspaceView.History);
    }

    private static FileItem[] Reuse(IReadOnlyList<FileItem> shown, FileItem[] read)
    {
        if (shown.Count == 0)
            return read;
        var byPath = new Dictionary<string, FileItem>(shown.Count, StringComparer.Ordinal);
        foreach (var item in shown)
            byPath.TryAdd(item.Path, item);
        for (var index = 0; index < read.Length; index++)
            if (byPath.TryGetValue(read[index].Path, out var existing) && existing.SameAs(read[index]))
                read[index] = existing;
        return read;
    }
}
