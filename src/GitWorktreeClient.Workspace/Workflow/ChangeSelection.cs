namespace GitWorktreeClient.Workspace.Workflow;

public enum ChangeSection { Unstaged, Staged }

/// <summary>
/// The Changes selection: one or more files of one section (selecting in one list clears the other) and the primary
/// file, the one whose comparison is shown (the most recently added). Immutable; the workflow replaces it.
/// </summary>
public sealed class ChangeSelection : IEquatable<ChangeSelection>
{
    public static readonly ChangeSelection None = new(ChangeSection.Unstaged, [], null);

    public ChangeSelection(ChangeSection section, IReadOnlyList<FileItem> items, FileItem? primary)
    {
        Section = section;
        Items = items;
        Primary = primary != null && items.Contains(primary) ? primary : items.Count > 0 ? items[^1] : null;
    }

    public ChangeSection Section { get; }
    public IReadOnlyList<FileItem> Items { get; }
    public FileItem? Primary { get; }
    public int Count => Items.Count;
    public bool IsEmpty => Items.Count == 0;

    public static ChangeSelection Single(FileItem? item) =>
        item == null ? None : new ChangeSelection(item.Staged ? ChangeSection.Staged : ChangeSection.Unstaged, [item], item);

    private HashSet<FileItem>? _set;

    public bool Contains(FileItem item) => (_set ??= new HashSet<FileItem>(Items, ReferenceEqualityComparer.Instance)).Contains(item);

    /// <summary>Same files (by reference), same section and same primary.</summary>
    public bool Equals(ChangeSelection? other) =>
        other != null && Section == other.Section && ReferenceEquals(Primary, other.Primary) &&
        Items.Count == other.Items.Count && Items.All(other.Contains);

    public override bool Equals(object? obj) => obj is ChangeSelection other && Equals(other);

    public override int GetHashCode() => HashCode.Combine(Section, Items.Count, Primary?.Path);

    // ------------------------------------------------------------------ section commands

    /// <summary>Every file of <paramref name="list"/>; the primary stays if it is in that section.</summary>
    public static ChangeSelection All(ChangeSection section, IReadOnlyList<FileItem> list, ChangeSelection current) =>
        new(section, list.ToArray(), current.Section == section ? current.Primary : list.FirstOrDefault());

    /// <summary>The files of <paramref name="list"/> that are not selected now (list order).</summary>
    public static ChangeSelection Invert(ChangeSection section, IReadOnlyList<FileItem> list, ChangeSelection current)
    {
        var selected = current.Section == section ? current.Items.ToHashSet() : [];
        var inverted = list.Where(item => !selected.Contains(item)).ToArray();
        return new ChangeSelection(section, inverted, inverted.FirstOrDefault());
    }

    public static bool CanSelectAll(ChangeSection section, IReadOnlyList<FileItem> list, ChangeSelection current) =>
        list.Count > 0 && (current.Section != section || current.Count < list.Count);

    public static bool CanClear(ChangeSection section, ChangeSelection current) => current.Section == section && !current.IsEmpty;

    // ------------------------------------------------------------------ after a refresh or a write

    /// <summary>
    /// Restores the selection by path after the lists were re-read: first in the section that owned it; when none of
    /// those paths remain there (a stage or unstage elsewhere), the same paths in the other section (R32 rule).
    /// </summary>
    public static ChangeSelection Restore(ChangeSelection previous, IReadOnlyList<FileItem> unstaged, IReadOnlyList<FileItem> staged)
    {
        if (previous.IsEmpty)
            return None;
        var paths = previous.Items.Select(item => item.Path).ToHashSet(StringComparer.Ordinal);
        foreach (var section in new[] { previous.Section, Other(previous.Section) })
        {
            var list = section == ChangeSection.Staged ? staged : unstaged;
            var found = list.Where(item => paths.Contains(item.Path)).ToArray();
            if (found.Length == 0)
                continue;
            var primary = previous.Primary is { } old ? found.FirstOrDefault(item => item.Path == old.Path) : null;
            return new ChangeSelection(section, found, primary ?? found[0]);
        }
        return None;
    }

    /// <summary>
    /// Where the selection goes after <paramref name="moved"/> left <paramref name="section"/> (staged or unstaged):
    /// the file that now sits where the first moved file was, so pressing Space repeatedly walks down the list; when
    /// the section is empty, the moved files in the other section.
    /// </summary>
    public static ChangeSelection AfterMove(ChangeSection section, IReadOnlyList<FileItem> before, IReadOnlyCollection<string> moved,
        string? primaryPath, IReadOnlyList<FileItem> unstaged, IReadOnlyList<FileItem> staged)
    {
        var after = section == ChangeSection.Staged ? staged : unstaged;
        var movedSet = moved as IReadOnlySet<string> ?? moved.ToHashSet(StringComparer.Ordinal);
        var remaining = after.Where(item => !movedSet.Contains(item.Path)).ToDictionary(item => item.Path, StringComparer.Ordinal);
        var anchor = -1;
        for (var index = 0; index < before.Count; index++)
            if (movedSet.Contains(before[index].Path))
            {
                anchor = index;
                break;
            }
        if (remaining.Count > 0)
        {
            if (anchor >= 0)
            {
                for (var index = anchor; index < before.Count; index++)
                    if (!movedSet.Contains(before[index].Path) && remaining.TryGetValue(before[index].Path, out var next))
                        return Single(next);
                for (var index = anchor - 1; index >= 0; index--)
                    if (remaining.TryGetValue(before[index].Path, out var previous))
                        return Single(previous);
            }
            return Single(after.First(item => !movedSet.Contains(item.Path)));
        }
        var other = section == ChangeSection.Staged ? unstaged : staged;
        var followed = other.Where(item => movedSet.Contains(item.Path)).ToArray();
        if (followed.Length > 0)
            return new ChangeSelection(Other(section), followed,
                followed.FirstOrDefault(item => item.Path == primaryPath) ?? followed[0]);
        // Nothing to follow (for example the files were discarded meanwhile): the first file anywhere.
        return Single(unstaged.FirstOrDefault() ?? staged.FirstOrDefault());
    }

    public static ChangeSection Other(ChangeSection section) =>
        section == ChangeSection.Staged ? ChangeSection.Unstaged : ChangeSection.Staged;

    /// <summary>"Stage 1 file", "Stage 3 files" (R32: "Stage selected files" with none).</summary>
    public static string CountLabel(string verb, int count) => count switch
    {
        0 => $"{verb} selected files",
        1 => $"{verb} 1 file",
        _ => $"{verb} {count:N0} files"
    };
}
