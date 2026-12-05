using System.Collections.ObjectModel;
using System.Windows.Controls;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public sealed class ChangesListBox : ListBox
{
    internal void UpdateRows(IReadOnlyList<Change> changes)
    {
        if (ItemsSource is not ObservableCollection<Change> current || !TryUpdateRows(current, changes))
            ItemsSource = new ObservableCollection<Change>(changes);
    }

    private static bool TryUpdateRows(ObservableCollection<Change> current, IReadOnlyList<Change> changes)
    {
        const int editLimit = 12;
        if (Math.Abs(current.Count - changes.Count) > editLimit)
            return false;

        var oldRows = new Dictionary<string, Change>(StringComparer.Ordinal);
        foreach (var row in current)
            if (!oldRows.TryAdd(row.Path, row))
                return false;
        var newPaths = changes.Select(row => row.Path).ToHashSet(StringComparer.Ordinal);
        if (newPaths.Count != changes.Count)
            return false;

        var edits = current.Count(row => !newPaths.Contains(row.Path)) +
            changes.Count(row => !oldRows.TryGetValue(row.Path, out var old) || old != row);
        if (edits > editLimit ||
            !current.Where(row => newPaths.Contains(row.Path)).Select(row => row.Path).SequenceEqual(
                changes.Where(row => oldRows.ContainsKey(row.Path)).Select(row => row.Path), StringComparer.Ordinal))
            return false;

        // Keep surviving rows and their WPF selection containers through a small status change.
        for (var index = current.Count - 1; index >= 0; index--)
            if (!newPaths.Contains(current[index].Path))
                current.RemoveAt(index);
        for (var index = 0; index < changes.Count; index++)
        {
            var row = changes[index];
            if (index == current.Count || current[index].Path != row.Path)
                current.Insert(index, row);
            else if (current[index] != row)
                current[index] = row;
        }
        return true;
    }

    internal void ReplaceSelection(IReadOnlyList<Change> changes)
    {
        var selected = SelectedItems.Cast<Change>().ToHashSet();
        if (selected.SetEquals(changes))
            return;
        if (changes.Count == Items.Count)
            SelectAll();
        else if (changes.Count > selected.Count && changes.Count - selected.Count <= 12 && selected.IsSubsetOf(changes))
        {
            foreach (var change in changes)
                if (!selected.Contains(change))
                    SelectedItems.Add(change);
        }
        else
            SetSelectedItems(changes);
    }

    public void InvertSelection()
    {
        var selected = SelectedItems.Cast<object>().ToHashSet();
        SetSelectedItems(Items.Cast<object>().Where(item => !selected.Contains(item)).ToArray());
    }
}
