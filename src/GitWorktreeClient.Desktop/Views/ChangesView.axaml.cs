using System.ComponentModel;
using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>
/// Unstaged and Staged lists. Selecting a file shows its comparison (latest request wins in the workflow); the two
/// lists share one selection. Owner: changes feature.
/// </summary>
public sealed partial class ChangesView : UserControl
{
    private ChangesWorkflow? _workflow;
    private bool _syncing;

    public ChangesView()
    {
        InitializeComponent();
        UnstagedList.SelectionChanged += (_, _) => OnSelected(UnstagedList, StagedList);
        StagedList.SelectionChanged += (_, _) => OnSelected(StagedList, UnstagedList);
    }

    public void Attach(ChangesWorkflow workflow)
    {
        _workflow = workflow;
        DataContext = workflow;
        workflow.PropertyChanged += OnWorkflowChanged;
    }

    /// <summary>The list that holds the selected file (focus target for F6).</summary>
    public Control FocusTarget => StagedList.SelectedItem != null ? StagedList : UnstagedList;

    private void OnSelected(ListBox list, ListBox other)
    {
        if (_syncing || _workflow == null)
            return;
        if (list.SelectedItem is FileItem item)
        {
            _syncing = true;
            other.SelectedItem = null;
            _syncing = false;
            _workflow.Select(item);
        }
    }

    private void OnWorkflowChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName != nameof(ChangesWorkflow.Selected) || _workflow == null)
            return;
        var selected = _workflow.Selected;
        _syncing = true;
        try
        {
            if (!ReferenceEquals(UnstagedList.SelectedItem, selected is { Staged: false } ? selected : null))
                UnstagedList.SelectedItem = selected is { Staged: false } ? selected : null;
            if (!ReferenceEquals(StagedList.SelectedItem, selected is { Staged: true } ? selected : null))
                StagedList.SelectedItem = selected is { Staged: true } ? selected : null;
        }
        finally { _syncing = false; }
    }
}
