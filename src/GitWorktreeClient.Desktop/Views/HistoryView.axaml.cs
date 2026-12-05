using System.ComponentModel;
using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>Commit list and the selected commit's changed files. Owner: history feature.</summary>
public sealed partial class HistoryView : UserControl
{
    private HistoryWorkflow? _workflow;
    private bool _syncing;

    public HistoryView()
    {
        InitializeComponent();
        CommitList.SelectionChanged += (_, _) =>
        {
            // A null selection comes from the list rebinding its items, not from the user.
            if (!_syncing && CommitList.SelectedItem is CommitItem commit)
                _workflow?.SelectCommit(commit);
        };
        CommitFiles.SelectionChanged += (_, _) =>
        {
            if (!_syncing && CommitFiles.SelectedItem is FileItem file)
                _workflow?.SelectFile(file);
        };
    }

    public void Attach(HistoryWorkflow workflow)
    {
        _workflow = workflow;
        DataContext = workflow;
        workflow.PropertyChanged += OnWorkflowChanged;
    }

    /// <summary>Focus target for F6: the commit list.</summary>
    public Control FocusTarget => CommitList;

    private void OnWorkflowChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_workflow == null)
            return;
        _syncing = true;
        try
        {
            switch (e.PropertyName)
            {
                case nameof(HistoryWorkflow.SelectedCommit):
                    CommitList.SelectedItem = _workflow.SelectedCommit;
                    break;
                case nameof(HistoryWorkflow.SelectedFile):
                case nameof(HistoryWorkflow.VisibleFiles):
                    CommitFiles.SelectedItem = _workflow.SelectedFile;
                    break;
            }
        }
        finally { _syncing = false; }
    }
}
