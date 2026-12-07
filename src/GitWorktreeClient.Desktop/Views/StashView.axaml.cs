using System.ComponentModel;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.VisualTree;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>
/// The stash list and one stash over <see cref="StashWorkflow"/>: arrows move in the list, Enter or a click opens a
/// stash, and Esc, Backspace or Alt+Left go back one level. Selecting a file shows its comparison. The workflow owns
/// the state; this view only forwards input and keeps the file selection in step. Owner: changes feature.
/// </summary>
public sealed partial class StashView : UserControl
{
    private StashWorkflow? _workflow;
    private bool _syncing;

    public StashView()
    {
        InitializeComponent();
        AddHandler(KeyDownEvent, OnKeyDown, RoutingStrategies.Tunnel);
        StashList.AddHandler(KeyDownEvent, OnListKeyDown, RoutingStrategies.Tunnel);
        StashList.Tapped += OnListTapped;
        StashFiles.SelectionChanged += (_, _) =>
        {
            if (!_syncing && StashFiles.SelectedItem is FileItem file)
                _workflow?.SelectFile(file);
        };
    }

    public void Attach(StashWorkflow workflow)
    {
        _workflow = workflow;
        DataContext = workflow;
        workflow.PropertyChanged += OnWorkflowChanged;
    }

    /// <summary>Focus target for F6: the stash list, or the open stash's files.</summary>
    public Control FocusTarget => DetailPanel.IsVisible ? StashFiles : StashList;

    /// <summary>Moves keyboard focus to the highlighted stash (or the first).</summary>
    public void FocusList(NavigationMethod method) => FocusRow(StashList, _workflow?.ListSelection, method);

    /// <summary>Moves keyboard focus to the open stash's selected file (or the first); false while there are none yet.</summary>
    public bool FocusFiles(NavigationMethod method)
    {
        if (StashFiles.ItemCount == 0)
            return false;
        FocusRow(StashFiles, StashFiles.SelectedItem, method);
        return true;
    }

    private static void FocusRow(ListBox list, object? item, NavigationMethod method)
    {
        if (item != null)
            list.ScrollIntoView(item);
        var row = (item != null ? list.ContainerFromItem(item) : null) ?? list.ContainerFromIndex(0);
        if (row == null || !row.Focus(method))
            list.Focus(method);
    }

    private void OnWorkflowChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_workflow == null)
            return;
        if (e.PropertyName is nameof(StashWorkflow.SelectedFile) or nameof(StashWorkflow.Files))
        {
            _syncing = true;
            try { StashFiles.SelectedItem = _workflow.SelectedFile; }
            finally { _syncing = false; }
            if (_workflow.SelectedFile is { } file)
                StashFiles.ScrollIntoView(file);
        }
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
        if (!back || e.Source is Visual source && source.FindAncestorOfType<TextBox>(includeSelf: true) != null)
            return;
        e.Handled = true;
        _workflow.Back();
    }

    private void OnListKeyDown(object? sender, KeyEventArgs e)
    {
        if (_workflow == null || e.KeyModifiers != KeyModifiers.None || e.Key != Key.Enter)
            return;
        if ((e.Source as Visual)?.FindAncestorOfType<ListBoxItem>(includeSelf: true)?.DataContext is not StashItem item)
            return;
        e.Handled = true;
        _workflow.OpenStash(item);
    }

    private void OnListTapped(object? sender, TappedEventArgs e)
    {
        if (_workflow != null && (e.Source as Visual)?.FindAncestorOfType<ListBoxItem>(includeSelf: true)?.DataContext is StashItem item)
            _workflow.OpenStash(item);
    }
}
