using Avalonia.Controls;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Shell;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>Tabs and the Changes and History panes. Owner: shell (frame); the panes belong to their features.</summary>
public sealed partial class Sidebar : UserControl
{
    private bool _syncing;

    public Sidebar()
    {
        InitializeComponent();
        Tabs.SelectedIndex = 0;
        Tabs.SelectionChanged += (_, _) =>
        {
            if (!_syncing)
                ViewSelected?.Invoke(Tabs.SelectedIndex == 1 ? WorkspaceView.History : WorkspaceView.Changes);
        };
    }

    /// <summary>The user picked a tab (the window switches the panes and the comparison in the same frame).</summary>
    public event Action<WorkspaceView>? ViewSelected;

    public void Attach(ShellViewModel shell)
    {
        DataContext = shell;
        Changes.Attach(shell.Changes);
        History.Attach(shell.History);
        ToolTip.SetTip(ChangesTab, shell.Commands[WorkspaceCommands.ShowChanges].Tooltip);
        ToolTip.SetTip(HistoryTab, shell.Commands[WorkspaceCommands.ShowHistory].Tooltip);
    }

    /// <summary>Shows the pane of <paramref name="view"/> and selects its tab without raising <see cref="ViewSelected"/>.</summary>
    public void ShowView(WorkspaceView view)
    {
        var history = view == WorkspaceView.History;
        ChangesPane.IsVisible = !history;
        History.IsVisible = history;
        _syncing = true;
        try { Tabs.SelectedIndex = history ? 1 : 0; }
        finally { _syncing = false; }
    }

    /// <summary>Focus target for F6 in the current view.</summary>
    public Control FocusTarget => History.IsVisible ? History.FocusTarget : Changes.FocusTarget;
}
