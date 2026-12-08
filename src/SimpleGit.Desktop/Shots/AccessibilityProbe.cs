using Avalonia.Automation.Peers;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.VisualTree;

namespace SimpleGit.Desktop.Shots;

/// <summary>
/// What a screen reader is told, read through the controls' automation peers (the same peers UI Automation and AT-SPI
/// use): the names of list and combo box rows, and the names and access keys of labeled controls. Used by the
/// self-checks to catch rows named after their item type and access-key underscores in names (QA D2, D11).
/// </summary>
internal static class AccessibilityProbe
{
    public static string? NameOf(Control control) => ControlAutomationPeer.CreatePeerForElement(control).GetName();

    public static string? AccessKeyOf(Control control) => ControlAutomationPeer.CreatePeerForElement(control).GetAccessKey();

    /// <summary>The help text a screen reader reads after the name (UIA <c>HelpText</c>, AT-SPI description).</summary>
    public static string? HelpTextOf(Control control) => ControlAutomationPeer.CreatePeerForElement(control).GetHelpText();

    /// <summary>
    /// The automation names of the realized rows of every list box and combo box under <paramref name="root"/>
    /// (combo boxes are opened briefly so their rows exist; <paramref name="pump"/> runs the dispatcher until a
    /// condition or a timeout).
    /// </summary>
    public static List<(string List, string? Name)> RowNames(Control root, Action<Func<bool>, int> pump)
    {
        var rows = new List<(string, string?)>();
        var lists = (root is ItemsControl self ? [self] : Enumerable.Empty<ItemsControl>())
            .Concat(root.GetVisualDescendants().OfType<ItemsControl>())
            .Where(list => list is ListBox or ComboBox && list.IsEffectivelyVisible && list.ItemCount > 0)
            .ToList();
        foreach (var list in lists)
        {
            var label = list.Name ?? list.GetType().Name;
            var combo = list as ComboBox;
            if (combo != null && combo.IsEnabled)
            {
                combo.IsDropDownOpen = true;
                pump(() => combo.ContainerFromIndex(0) != null, 2_000);
            }
            for (var index = 0; index < list.ItemCount; index++)
                if (list.ContainerFromIndex(index) is { } container)
                    rows.Add((label, NameOf(container)));
            if (combo != null)
            {
                combo.IsDropDownOpen = false;
                pump(() => !combo.IsDropDownOpen, 1_000);
            }
        }
        return rows;
    }

    /// <summary>A name that is a CLR type name ("SimpleGit.Workspace.Workflow.CommitItem"), or empty.</summary>
    public static bool IsTypeNameOrEmpty(string? name) =>
        string.IsNullOrWhiteSpace(name) || name.Contains("SimpleGit.", StringComparison.Ordinal) ||
        name.StartsWith("System.", StringComparison.Ordinal) || name.StartsWith("Avalonia.", StringComparison.Ordinal);

    /// <summary>
    /// Buttons, toggles, check boxes, radio buttons, labels and menu items under <paramref name="root"/> whose text has an
    /// access-key underscore ("_Add…"): their automation name must not contain it, and the access key must be reported.
    /// Returns the problems found, empty when none.
    /// </summary>
    public static List<string> AccessKeyProblems(Control root)
    {
        var problems = new List<string>();
        var controls = root.GetVisualDescendants().OfType<Control>().Prepend(root)
            .Where(control => control is ContentControl or MenuItem && control.IsEffectivelyVisible);
        foreach (var control in controls)
        {
            var text = control switch
            {
                MenuItem { Header: string header } => header,
                ContentControl { Content: string content } => content,
                ContentControl { Content: AccessText access } => access.Text,
                _ => null
            };
            if (text == null || !HasAccessKey(text, out var key))
                continue;
            var name = NameOf(control);
            var reported = AccessKeyOf(control);
            if (name == null || name.Contains('_', StringComparison.Ordinal) && !text.Contains("__", StringComparison.Ordinal))
                problems.Add($"{control.GetType().Name} “{text}” is named “{name}”");
            else if (!string.Equals(reported, $"Alt+{char.ToUpperInvariant(key)}", StringComparison.Ordinal))
                problems.Add($"{control.GetType().Name} “{text}” reports access key “{reported}”");
        }
        return problems;
    }

    private static bool HasAccessKey(string text, out char key)
    {
        for (var index = 0; index < text.Length - 1; index++)
        {
            if (text[index] != '_')
                continue;
            if (text[index + 1] == '_')
            {
                index++;
                continue;
            }
            key = text[index + 1];
            return true;
        }
        key = default;
        return false;
    }
}
