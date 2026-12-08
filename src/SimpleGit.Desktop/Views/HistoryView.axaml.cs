using System.ComponentModel;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using Avalonia.VisualTree;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Views;

/// <summary>
/// Commit list (multi-selection with Ctrl/Shift), search, paging, the squash selection bar and the selected commit's
/// changed files. The list and the workflow keep their selections in step; rebinding the rows never counts as a user
/// selection. Owner: history feature.
/// </summary>
public sealed partial class HistoryView : UserControl
{
    private HistoryWorkflow? _workflow;
    private bool _syncing;

    static HistoryView()
    {
        Dialogs.DialogViews.Register<SquashDialog>(() => new Dialogs.SquashDialogView());
        Dialogs.DialogViews.Register<UndoCommitDialog>(() => new Dialogs.UndoCommitDialogView());
        Dialogs.DialogViews.Register<CherryPickDialog>(() => new Dialogs.CherryPickDialogView());
    }

    public HistoryView()
    {
        InitializeComponent();
        CommitList.SelectionChanged += OnCommitSelectionChanged;
        CommitFiles.SelectionChanged += (_, _) =>
        {
            if (!_syncing && CommitFiles.SelectedItem is FileItem file)
                _workflow?.SelectFile(file);
        };
        SearchBox.AddHandler(KeyDownEvent, OnSearchKeyDown, RoutingStrategies.Tunnel);
        ClearSelectionButton.Click += (_, _) =>
        {
            if (_workflow?.SelectedCommit is { } focused)
                _workflow.SetSelection([focused], focused);
        };
        // The Undo row action acts on its own row: select it, then run the command (which works on the selection).
        CommitList.AddHandler(Button.ClickEvent, OnRowButtonClick);
        // Menu headers count the selection ("Copy 3 commit IDs"): refresh them each time the menu opens.
        if (CommitList.ContextFlyout is MenuFlyout menu)
            menu.Opening += (_, _) => RefreshMenuHeaders(menu);
    }

    private void RefreshMenuHeaders(MenuFlyout menu)
    {
        // History of another branch: the cherry-pick leads (with its separator); undo and squash, which edit the checked-out
        // branch, leave the menu with theirs. The flyout's data context is the row, so this is set here, not bound.
        var separators = menu.Items.OfType<Separator>().ToArray();
        if (separators.Length >= 2)
        {
            separators[0].IsVisible = _workflow?.IsOtherBranch == true;
            separators[^1].IsVisible = _workflow?.IsOtherBranch != true;
        }
        if (Input.CommandBinder.Resolve(this) is not { } registry)
            return;
        foreach (var item in menu.Items.OfType<MenuItem>())
            if (Input.CommandBinder.GetCommand(item) is { } id && registry.TryGet(id, out var command))
                item.Header = registry.AccessText(command);
    }

    public void Attach(HistoryWorkflow workflow)
    {
        _workflow = workflow;
        DataContext = workflow;
        workflow.PropertyChanged += OnWorkflowChanged;
    }

    /// <summary>Focus target for F6: the commit list.</summary>
    public Control FocusTarget => CommitList;

    /// <summary>The search field (Primary+F focuses it).</summary>
    public TextBox Search => SearchBox;

    protected override void OnAttachedToVisualTree(VisualTreeAttachmentEventArgs e)
    {
        base.OnAttachedToVisualTree(e);
        if (TopLevel.GetTopLevel(this) is MainWindow window &&
            window.Shell.Commands[HistoryCommands.Search] is { IsImplemented: false } search)
            search.SetHandler(_ =>
            {
                if (window.Shell.Workspace.View != WorkspaceView.History)
                    window.SelectView(WorkspaceView.History);
                Dispatcher.UIThread.Post(() =>
                {
                    SearchBox.Focus(NavigationMethod.Tab);
                    SearchBox.SelectAll();
                }, DispatcherPriority.Input);
            });
    }

    private void OnSearchKeyDown(object? sender, KeyEventArgs e)
    {
        if (_workflow == null)
            return;
        switch (e.Key)
        {
            case Key.Enter when e.KeyModifiers == KeyModifiers.None:
                _workflow.SearchText = SearchBox.Text ?? "";
                _workflow.Search();
                e.Handled = true;
                break;
            case Key.Escape when _workflow.HasSearchText || _workflow.IsSearchActive:
                _workflow.ClearSearch();
                e.Handled = true;
                break;
            case Key.Down when e.KeyModifiers == KeyModifiers.None && _workflow.Commits.Count > 0:
                // Down from the search field moves into the results.
                var row = CommitList.ContainerFromItem(CommitList.SelectedItem ?? _workflow.Commits[0]) ?? CommitList.ContainerFromIndex(0);
                row?.Focus(NavigationMethod.Directional);
                e.Handled = true;
                break;
        }
    }

    private void OnRowButtonClick(object? sender, RoutedEventArgs e)
    {
        if (_workflow == null || e.Source is not Visual source ||
            source.FindAncestorOfType<Button>(includeSelf: true) is not { } button || !button.Classes.Contains("undo") ||
            button.DataContext is not CommitItem item)
            return;
        e.Handled = true;
        _workflow.SetSelection([item], item);
        if (TopLevel.GetTopLevel(this) is MainWindow window)
            _ = window.Shell.Commands[HistoryCommands.UndoCommit].ExecuteAsync();
    }

    private void OnCommitSelectionChanged(object? sender, SelectionChangedEventArgs e)
    {
        // A selection change while the rows are rebound comes from the list, not from the user.
        if (_syncing || _workflow == null)
            return;
        var selected = CommitList.SelectedItems?.OfType<CommitItem>().ToArray() ?? [];
        // Rows replaced under the selection (a new page or search): not a deselection by the user.
        if (selected.Length == 0 && e.RemovedItems.OfType<CommitItem>().All(item => !_workflow.Commits.Contains(item)))
            return;
        var primary = e.AddedItems.OfType<CommitItem>().LastOrDefault() is { } added && selected.Contains(added)
            ? added
            : _workflow.SelectedCommit is { } current && selected.Contains(current) ? current : selected.FirstOrDefault();
        _workflow.SetSelection(selected, primary);
    }

    private void OnWorkflowChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_workflow == null)
            return;
        switch (e.PropertyName)
        {
            case nameof(HistoryWorkflow.Commits):
            case nameof(HistoryWorkflow.SelectedCommits):
                SyncCommitSelection();
                break;
            case nameof(HistoryWorkflow.Files):
                // Another commit's or parent's files replace the list: start them at the top. Otherwise the panel
                // anchors the new rows at the previous list's measured viewport: after a selection had scrolled the
                // previous list (1040×608), the new first row sat one row down below an empty band, and stayed there.
                // The offset goes to the top and is laid out (old rows, one pass) before the rows are replaced, so the
                // panel's anchor is row 0 at 0. Only when the list was scrolled; the filter keeps the same files.
                if (CommitFiles.Scroll is ScrollViewer files && files.Offset != default)
                {
                    files.Offset = default;
                    if (CommitFiles.IsEffectivelyVisible)
                        CommitFiles.UpdateLayout();
                }
                break;
            case nameof(HistoryWorkflow.SelectedFile):
            case nameof(HistoryWorkflow.VisibleFiles):
                _syncing = true;
                try { CommitFiles.SelectedItem = _workflow.SelectedFile; }
                finally { _syncing = false; }
                break;
            case nameof(HistoryWorkflow.SearchText):
                if (SearchBox.Text != _workflow.SearchText)
                    SearchBox.Text = _workflow.SearchText;
                break;
        }
    }

    private void SyncCommitSelection()
    {
        if (_workflow == null || CommitList.Selection is not { } selection)
            return;
        var wanted = _workflow.SelectedCommits;
        var current = CommitList.SelectedItems?.OfType<CommitItem>().ToArray() ?? [];
        if (current.Length == wanted.Count && current.All(wanted.Contains))
            return;
        _syncing = true;
        try
        {
            selection.BeginBatchUpdate();
            try
            {
                selection.Clear();
                var items = _workflow.Commits;
                foreach (var item in wanted)
                {
                    var index = IndexOf(items, item);
                    if (index >= 0)
                        selection.Select(index);
                }
                if (_workflow.SelectedCommit is { } focused && IndexOf(items, focused) is var anchor and >= 0 && wanted.Contains(focused))
                    selection.AnchorIndex = anchor;
            }
            finally { selection.EndBatchUpdate(); }
            // A selection made by the workflow (restore, auto-select, the squash bar) is brought into view.
            if (wanted.Count > 0 && CommitList.IsEffectivelyVisible)
                CommitList.ScrollIntoView(_workflow.SelectedCommit is { } shown && wanted.Contains(shown) ? shown : wanted[0]);
        }
        finally { _syncing = false; }
    }

    private static int IndexOf(IReadOnlyList<CommitItem> items, CommitItem item)
    {
        for (var index = 0; index < items.Count; index++)
            if (ReferenceEquals(items[index], item))
                return index;
        return -1;
    }
}
