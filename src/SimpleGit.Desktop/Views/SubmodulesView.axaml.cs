using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.VisualTree;
using SimpleGit.Desktop.Input;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Views;

/// <summary>
/// The Submodules list over <see cref="SubmodulesWorkflow"/>: arrows move (the detail follows), Enter or a double-click
/// opens the submodule (Initialize for one that is not initialized), and Esc, Backspace or Alt+Left go back to Changes.
/// The workflow owns the state; this view forwards input. Owner: changes feature.
/// </summary>
public sealed partial class SubmodulesView : UserControl
{
    private SubmodulesWorkflow? _workflow;

    public SubmodulesView()
    {
        InitializeComponent();
        AddHandler(KeyDownEvent, OnKeyDown, RoutingStrategies.Tunnel);
        SubmoduleList.AddHandler(KeyDownEvent, OnListKeyDown, RoutingStrategies.Tunnel);
        SubmoduleList.DoubleTapped += (_, e) =>
        {
            if ((e.Source as Visual)?.FindAncestorOfType<ListBoxItem>(includeSelf: true)?.DataContext is SubmoduleItem item)
                Activate(item);
        };
    }

    public void Attach(SubmodulesWorkflow workflow)
    {
        _workflow = workflow;
        DataContext = workflow;
        // "Sync the URL of web", "Remove web…": the binder sets a menu item's header once; the labels follow the selection.
        if (SubmoduleMenuButton.Flyout is MenuFlyout menu)
            menu.Opening += (_, _) =>
            {
                if (CommandBinder.Resolve(this) is not { } commands)
                    return;
                foreach (var item in menu.Items.OfType<MenuItem>())
                    if (CommandBinder.GetCommand(item) is { } id && commands.TryGet(id, out var command))
                        item.Header = commands.AccessText(command);
            };
    }

    /// <summary>Focus target for F6: the list.</summary>
    public Control FocusTarget => SubmoduleList;

    /// <summary>Moves keyboard focus to the highlighted submodule (or the first).</summary>
    public void FocusList(NavigationMethod method)
    {
        var item = _workflow?.ListSelection;
        if (item != null)
            SubmoduleList.ScrollIntoView(item);
        var row = (item != null ? SubmoduleList.ContainerFromItem(item) : null) ?? SubmoduleList.ContainerFromIndex(0);
        if (row == null || !row.Focus(method))
            SubmoduleList.Focus(method);
    }

    private void OnKeyDown(object? sender, KeyEventArgs e)
    {
        if (_workflow == null || e.Handled)
            return;
        var back = e.Key switch
        {
            Key.Escape or Key.Back => e.KeyModifiers == KeyModifiers.None,
            Key.Left => e.KeyModifiers == KeyModifiers.Alt,
            _ => false
        };
        if (!back)
            return;
        e.Handled = true;
        _workflow.Close();
    }

    private void OnListKeyDown(object? sender, KeyEventArgs e)
    {
        if (_workflow == null || e.KeyModifiers != KeyModifiers.None || e.Key != Key.Enter)
            return;
        if ((e.Source as Visual)?.FindAncestorOfType<ListBoxItem>(includeSelf: true)?.DataContext is not SubmoduleItem item)
            return;
        e.Handled = true;
        Activate(item);
    }

    /// <summary>Opens the submodule, or initializes one that is not initialized.</summary>
    private void Activate(SubmoduleItem item)
    {
        if (CommandBinder.Resolve(this) is not { } commands)
            return;
        _ = commands[item.IsInitialized ? SubmoduleCommands.Open : SubmoduleCommands.Initialize].ExecuteAsync(item);
    }
}
