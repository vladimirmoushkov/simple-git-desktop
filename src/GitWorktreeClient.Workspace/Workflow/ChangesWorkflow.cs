using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>Unstaged and staged lists of the open checkout and the selected file's comparison. UI thread.</summary>
public sealed class ChangesWorkflow : ObservableObject
{
    private readonly WorkspaceController _owner;
    private IReadOnlyList<FileItem> _unstaged = [];
    private IReadOnlyList<FileItem> _staged = [];
    private FileItem? _selected;

    internal ChangesWorkflow(WorkspaceController owner, IUiDispatcher ui, ComparisonService service)
    {
        _owner = owner;
        Comparison = new ComparisonWorkflow(ui, service, "Select a changed file", owner.Time);
        ListState = new ViewState(ui, owner.Time);
    }

    public IReadOnlyList<FileItem> Unstaged { get => _unstaged; private set { if (Set(ref _unstaged, value)) Raise(nameof(HasUnstaged)); } }
    public IReadOnlyList<FileItem> Staged { get => _staged; private set { if (Set(ref _staged, value)) Raise(nameof(HasStaged)); } }
    public bool HasUnstaged => _unstaged.Count > 0;
    public bool HasStaged => _staged.Count > 0;
    public FileItem? Selected { get => _selected; private set => Set(ref _selected, value); }
    public ComparisonWorkflow Comparison { get; }
    public int Count => _unstaged.Count + _staged.Count;

    /// <summary>Empty, loading and error message for the lists.</summary>
    public ViewState ListState { get; }

    internal static (FileItem[] Unstaged, FileItem[] Staged) BuildLists(RepositoryStatus status) =>
        (status.Changes.Where(change => change.IsUnstaged).Select(change => FileItem.FromChange(change, staged: false)).ToArray(),
         status.Changes.Where(change => change.IsStaged && !change.IsUnmerged).Select(change => FileItem.FromChange(change, staged: true)).ToArray());

    internal void ShowOpeningState() => ListState.ShowLoading("Reading changes…");

    internal void ShowWelcomeState() => ListState.ShowContent();

    /// <param name="replaced">A different checkout was opened: the previous selection does not carry over.</param>
    internal void Load(FileItem[] unstaged, FileItem[] staged, bool selectFirst, bool replaced)
    {
        var previous = replaced ? null : _selected;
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
        if (unstaged.Length + staged.Length == 0)
            ListState.ShowEmpty("No changes in this checkout");
        else
            ListState.ShowContent();
        var restored = previous == null ? null
            : (previous.Staged ? staged : unstaged).FirstOrDefault(item => item.Path == previous.Path);
        if (restored != null)
            Select(restored);
        else if (selectFirst)
            Select(unstaged.FirstOrDefault() ?? staged.FirstOrDefault());
        else
            Select(null);
    }

    public void Select(FileItem? item)
    {
        Selected = item;
        ShowSelection();
    }

    /// <summary>Called when the Changes view becomes visible again: revalidates the shown comparison.</summary>
    public void Reveal() => ShowSelection();

    public DiffRequest? RequestFor(FileItem? item) => _owner.Session is { } session ? RequestFor(item, session.Location) : null;

    internal static DiffRequest? RequestFor(FileItem? item, RepositoryLocation location)
    {
        if (item?.Change is not { } change || location.WorktreePath is not { } directory)
            return null;
        var kind = item.Staged ? DiffKind.Index : change.IsUntracked ? DiffKind.Untracked : DiffKind.Worktree;
        return new DiffRequest(directory, change.Path, change.OldPath, kind);
    }

    private void ShowSelection()
    {
        if (_owner.Session is { } session && RequestFor(_selected) is { } request)
            Comparison.Show(session.Git, session.Location, request, session.Status.Head);
        else
            Comparison.Clear(Count == 0 ? "No changes in this checkout" : "Select a changed file");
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
