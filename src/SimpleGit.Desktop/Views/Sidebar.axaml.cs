using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Data;
using Avalonia.Input;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Views;

/// <summary>Tabs and the Changes and History panes. Owner: shell (frame); the panes belong to their features.</summary>
public sealed partial class Sidebar : UserControl
{
    private bool _syncing;
    private WorkspaceView _view = WorkspaceView.Changes;
    private StashWorkflow? _stashes;
    private SubmodulesWorkflow? _submodules;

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

    /// <summary>The view whose pane is shown.</summary>
    public WorkspaceView View => _view;

    public void Attach(ShellViewModel shell)
    {
        DataContext = shell;
        Changes.Attach(shell.Changes);
        History.Attach(shell.History);
        Stashes.Attach(shell.Stashes);
        SubmoduleList.Attach(shell.Submodules);
        _stashes = shell.Stashes;
        _submodules = shell.Submodules;
        shell.Submodules.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(SubmodulesWorkflow.IsOpen))
                OnSubmodulesPageChanged();
        };
        shell.Stashes.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(StashWorkflow.Page))
                OnStashPageChanged();
        };
        // The tabs follow their commands: enabled state and tooltip ("Show changes (Ctrl+1)", or why it is disabled:
        // "Open a repository first", "A bare repository has no working files").
        foreach (var (tab, id) in new[] { (ChangesTab, WorkspaceCommands.ShowChanges), (HistoryTab, WorkspaceCommands.ShowHistory) })
        {
            var command = shell.Commands[id];
            ToolTip.SetShowOnDisabled(tab, true);
            tab.Bind(ToolTip.TipProperty, new Binding(nameof(AppCommand.Tooltip)) { Source = command });
            tab.Bind(IsEnabledProperty, new Binding(nameof(AppCommand.IsEnabled)) { Source = command });
            // The help text follows the tooltip, so a screen reader also hears why a tab is disabled.
            tab.Bind(AutomationProperties.HelpTextProperty, new Binding(nameof(AppCommand.Tooltip)) { Source = command });
            if (command.GestureText is { } gesture)
                AutomationProperties.SetAcceleratorKey(tab, gesture);
        }
    }

    /// <summary>Shows the pane of <paramref name="view"/> and selects its tab without raising <see cref="ViewSelected"/>.</summary>
    public void ShowView(WorkspaceView view)
    {
        _view = view;
        UpdatePanes();
        _syncing = true;
        try { Tabs.SelectedIndex = view == WorkspaceView.History ? 1 : 0; }
        finally { _syncing = false; }
    }

    /// <summary>The Changes tab shows its lists, or the stash pane in their place; History shows its own pane.</summary>
    private void UpdatePanes()
    {
        var history = _view == WorkspaceView.History;
        var stash = !history && _stashes?.IsOpen == true;
        var submodules = !history && !stash && _submodules?.IsOpen == true;
        ChangesPane.IsVisible = !history && !stash && !submodules;
        Stashes.IsVisible = stash;
        SubmoduleList.IsVisible = submodules;
        History.IsVisible = history;
    }

    /// <summary>
    /// The Submodules list opened or closed: show it, and move keyboard focus with it when it was in the sidebar (into the
    /// list, or back to the Submodules row).
    /// </summary>
    private void OnSubmodulesPageChanged()
    {
        if (_submodules is not { } submodules)
            return;
        var focused = TopLevel.GetTopLevel(this)?.FocusManager?.GetFocusedElement();
        var follow = focused == null || focused is Window || IsKeyboardFocusWithin;
        UpdatePanes();
        if (!follow || _view != WorkspaceView.Changes)
            return;
        var method = focused is Control { Classes: var classes } && classes.Contains(":focus-visible")
            ? NavigationMethod.Directional : NavigationMethod.Unspecified;
        var open = submodules.IsOpen;
        Dispatcher.UIThread.Post(() =>
        {
            if (submodules.IsOpen != open)
                return;
            if (open)
                SubmoduleList.FocusList(method);
            else if (SubmodulesRow.IsEffectivelyVisible)
                SubmodulesRow.Focus(method == NavigationMethod.Unspecified ? method : NavigationMethod.Tab);
            else
                FocusChanges(method);
        }, DispatcherPriority.Loaded);
    }

    /// <summary>
    /// The stash pane opened, moved or closed: show it, and move keyboard focus with it when it was in the sidebar (into the
    /// list, onto the open stash's files, back to the stash's row, or to the stash row after Back from the list).
    /// </summary>
    private void OnStashPageChanged()
    {
        if (_stashes is not { } stashes)
            return;
        var focused = TopLevel.GetTopLevel(this)?.FocusManager?.GetFocusedElement();
        var follow = focused == null || focused is Window || IsKeyboardFocusWithin;
        UpdatePanes();
        if (!follow || _view != WorkspaceView.Changes)
            return;
        // The ring follows only keyboard use: after a click the new place takes focus without it (DESIGN.md "States").
        var method = focused is Control { Classes: var classes } && classes.Contains(":focus-visible")
            ? NavigationMethod.Directional : NavigationMethod.Unspecified;
        var page = stashes.Page;
        var how = stashes.LastNavigation;
        Dispatcher.UIThread.Post(() =>
        {
            if (stashes.Page != page)
                return;
            switch (page)
            {
                case StashPage.List:
                    Stashes.FocusList(method);
                    break;
                case StashPage.Detail:
                    // The files may still be reading: focus them when they arrive, if nothing else took focus meanwhile.
                    if (!Stashes.FocusFiles(method))
                    {
                        Stashes.DetailBackButton.Focus(method);
                        void Arrived()
                        {
                            stashes.FilesApplied -= Arrived;
                            Dispatcher.UIThread.Post(() =>
                            {
                                if (stashes.Page == StashPage.Detail && Stashes.DetailBackButton.IsFocused)
                                    Stashes.FocusFiles(method);
                            }, DispatcherPriority.Loaded);
                        }
                        stashes.FilesApplied += Arrived;
                    }
                    break;
                case StashPage.None when how == StashNavigation.Back && StashRow.IsEffectivelyVisible:
                    StashRow.Focus(method == NavigationMethod.Unspecified ? method : NavigationMethod.Tab);
                    break;
                default:
                    FocusChanges(method);
                    break;
            }
        }, DispatcherPriority.Loaded);
    }

    private void FocusChanges(NavigationMethod method)
    {
        if (Changes.FocusTarget is ListBox { ItemCount: > 0 } list)
        {
            var row = (list.SelectedItem != null ? list.ContainerFromItem(list.SelectedItem) : null) ?? list.ContainerFromIndex(0);
            if (row != null && row.Focus(method))
                return;
        }
        if (StashRow.IsEffectivelyVisible && StashRow.Focus(method))
            return;
        ChangesTab.Focus(method);
    }

    /// <summary>Focus target for F6 in the current view.</summary>
    public Control FocusTarget => History.IsVisible ? History.FocusTarget : Stashes.IsVisible ? Stashes.FocusTarget
        : SubmoduleList.IsVisible ? SubmoduleList.FocusTarget : Changes.FocusTarget;
}
