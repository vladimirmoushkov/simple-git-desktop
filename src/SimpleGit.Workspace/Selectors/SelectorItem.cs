using System.Windows.Input;
using SimpleGit.Workspace.Commands;

namespace SimpleGit.Workspace.Selectors;

/// <summary>
/// A two-line row in a selector flyout: title and a muted detail on the first line with tags (Main, Locked,
/// Missing, Current), a secondary line (usually a path), and row actions shown on hover and keyboard focus.
/// Built off the UI thread; immutable.
/// </summary>
public abstract class SelectorItem
{
    protected SelectorItem(string key, string title, string? detail, string? subtitle)
    {
        Key = key;
        Title = title;
        Detail = detail;
        Subtitle = subtitle;
        SearchText = string.Join('\n', new[] { title, detail, subtitle }.Where(part => !string.IsNullOrEmpty(part)));
    }

    /// <summary>Stable identity across reloads (a path, a branch name), for keeping the highlight.</summary>
    public string Key { get; }
    public string Title { get; }
    public string? Detail { get; }
    public string? Subtitle { get; }
    public bool HasDetail => !string.IsNullOrEmpty(Detail);
    public bool HasSubtitle => !string.IsNullOrEmpty(Subtitle);

    /// <summary>Text the filter matches against.</summary>
    public string SearchText { get; }

    public IReadOnlyList<string> Tags { get; init; } = [];
    public bool HasTags => Tags.Count > 0;

    /// <summary>The checked-out repository, worktree or branch.</summary>
    public bool IsCurrent { get; init; }

    /// <summary>Rows that cannot be chosen (a missing worktree) stay visible but cannot be accepted.</summary>
    public bool IsEnabled { get; init; } = true;

    public string? Tooltip { get; init; }

    /// <summary>Indented under the row above it (a submodule under its superproject in the repository flyout).</summary>
    public bool IsNested { get; init; }

    public IReadOnlyList<SelectorRowAction> Actions { get; private set; } = [];
    public bool HasActions => Actions.Count > 0;

    /// <summary>Accessible name: title, detail and tags, then "current" unless a tag already says so; each fact once.</summary>
    public string AccessibleName => string.Join(", ", new[] { Title, Detail }.Concat(Tags)
        .Concat(IsCurrent && !Tags.Contains("Current", StringComparer.OrdinalIgnoreCase) ? ["current"] : [])
        .Where(part => !string.IsNullOrEmpty(part)).Distinct(StringComparer.OrdinalIgnoreCase));

    /// <summary>Automation peers fall back to the item's text; never the type name.</summary>
    public override string ToString() => AccessibleName;

    /// <summary>Attaches the row actions (commands receive this item as their parameter).</summary>
    public void SetActions(IEnumerable<AppCommand> commands) =>
        Actions = commands.Select(command => new SelectorRowAction(command, this)).ToArray();
}

/// <summary>A row action: an app command bound to its row item.</summary>
public sealed class SelectorRowAction : ICommand
{
    public SelectorRowAction(AppCommand command, SelectorItem item)
    {
        Command = command;
        Item = item;
    }

    public AppCommand Command { get; }
    public SelectorItem Item { get; }
    public string? Icon => Command.Icon;
    public string Label => Command.Label;

    public string Tooltip => Command.IsImplemented
        ? $"{Command.Label.TrimEnd('…')} {Item.Title}"
        : $"{Command.Label}: {AppCommand.NotAvailable}";

    public string AccessibleName => $"{Command.Label.TrimEnd('…')} {Item.Title}";

    public event EventHandler? CanExecuteChanged
    {
        add => Command.CanExecuteChanged += value;
        remove => Command.CanExecuteChanged -= value;
    }

    public bool CanExecute(object? parameter) => Command.CanExecute(Item);
    public void Execute(object? parameter) => _ = Command.ExecuteAsync(Item);
}

/// <summary>Filtering for selector flyouts: every word must match; title matches rank first.</summary>
public static class SelectorFilter
{
    public static IReadOnlyList<T> Apply<T>(IReadOnlyList<T> items, string? filter) where T : SelectorItem
    {
        var text = filter?.Trim() ?? "";
        if (text.Length == 0)
            return items;
        var tokens = text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
        var matches = new List<(T Item, int Rank, int Index)>();
        for (var index = 0; index < items.Count; index++)
        {
            var item = items[index];
            if (!tokens.All(token => item.SearchText.Contains(token, StringComparison.OrdinalIgnoreCase)))
                continue;
            matches.Add((item, Rank(item, text, tokens), index));
        }
        matches.Sort((left, right) => left.Rank != right.Rank ? left.Rank.CompareTo(right.Rank) : left.Index.CompareTo(right.Index));
        return matches.Select(match => match.Item).ToArray();
    }

    /// <summary>0: title starts with the filter; 1: a title word starts with it; 2: the title has every word; 3: elsewhere.</summary>
    private static int Rank(SelectorItem item, string text, string[] tokens)
    {
        var title = item.Title;
        if (title.StartsWith(text, StringComparison.OrdinalIgnoreCase))
            return 0;
        var at = title.IndexOf(text, StringComparison.OrdinalIgnoreCase);
        if (at > 0 && !char.IsLetterOrDigit(title[at - 1]))
            return 1;
        if (tokens.All(token => title.Contains(token, StringComparison.OrdinalIgnoreCase)))
            return 2;
        return 3;
    }
}
