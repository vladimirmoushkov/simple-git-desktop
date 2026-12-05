using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Comparison;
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
        Comparison = new ComparisonWorkflow(ui, service, "Select a changed file");
    }

    public IReadOnlyList<FileItem> Unstaged { get => _unstaged; private set => Set(ref _unstaged, value); }
    public IReadOnlyList<FileItem> Staged { get => _staged; private set => Set(ref _staged, value); }
    public FileItem? Selected { get => _selected; private set => Set(ref _selected, value); }
    public ComparisonWorkflow Comparison { get; }
    public int Count => _unstaged.Count + _staged.Count;

    internal static (FileItem[] Unstaged, FileItem[] Staged) BuildLists(RepositoryStatus status) =>
        (status.Changes.Where(change => change.IsUnstaged).Select(change => FileItem.FromChange(change, staged: false)).ToArray(),
         status.Changes.Where(change => change.IsStaged && !change.IsUnmerged).Select(change => FileItem.FromChange(change, staged: true)).ToArray());

    internal void Load(FileItem[] unstaged, FileItem[] staged, bool selectFirst)
    {
        var previous = _selected;
        Unstaged = unstaged;
        Staged = staged;
        Raise(nameof(Count));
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

    public DiffRequest? RequestFor(FileItem? item)
    {
        if (item?.Change is not { } change || _owner.Session?.Location.WorktreePath is not { } directory)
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
}
