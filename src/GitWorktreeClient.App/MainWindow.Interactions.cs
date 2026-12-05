using System.IO;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Threading;
using GitWorktreeClient.Core;

namespace GitWorktreeClient.App;

public partial class MainWindow
{
    private enum SyncAction { None, Fetch, Pull, Push, Publish, Resolve, Configure }
    private enum Activity { None, Open, Status, History, CommitFiles, Revision, Write }

    private readonly DispatcherTimer _syncHoldTimer = new(DispatcherPriority.Input)
        { Interval = TimeSpan.FromMilliseconds(440) };
    private readonly DispatcherTimer _progressDelay = new(DispatcherPriority.Background)
        { Interval = TimeSpan.FromMilliseconds(160) };
    private SyncAction _syncAction;
    private bool _syncHeld;
    private string? _openActivity;
    private string? _writeActivity;
    private CancellationTokenSource? _writeCancellation;
    private bool _writeDetached;
    private bool _compactHeader;

    private void InitializeInteractions()
    {
        _syncHoldTimer.Tick += (_, _) =>
        {
            _syncHoldTimer.Stop();
            if (!PrimarySyncButton.IsPressed || !SyncOptionsButton.IsVisible || !SyncOptionsButton.IsEnabled)
                return;
            _syncHeld = true;
            PrimarySyncButton.ReleaseMouseCapture();
            OpenSyncMenu();
        };
        _progressDelay.Tick += (_, _) =>
        {
            _progressDelay.Stop();
            UpdateProgress(show: true);
        };
        HistorySearchTimer.Tick += async (_, _) =>
        {
            HistorySearchTimer.Stop();
            await ApplyHistorySearchAsync();
        };
    }

    private void OnMinimize(object sender, RoutedEventArgs e) => SystemCommands.MinimizeWindow(this);
    private void OnClose(object sender, RoutedEventArgs e) => SystemCommands.CloseWindow(this);

    private void OnMaximizeRestore(object sender, RoutedEventArgs e)
    {
        if (WindowState == WindowState.Maximized)
            SystemCommands.RestoreWindow(this);
        else
            SystemCommands.MaximizeWindow(this);
    }

    private void OnWindowStateChanged(object? sender, EventArgs e)
    {
        if (MaximizeButton == null)
            return;
        var maximized = WindowState == WindowState.Maximized;
        MaximizeButton.Content = maximized ? "\uE923" : "\uE922";
        MaximizeButton.ToolTip = maximized ? "Restore" : "Maximize";
        AutomationProperties.SetName(MaximizeButton, (string)MaximizeButton.ToolTip);
    }

    private bool RegistryOpen
    {
        get => RepositoriesFlyout.Visibility == Visibility.Visible;
        set
        {
            RepositoriesFlyout.Visibility = value ? Visibility.Visible : Visibility.Collapsed;
            RepositoryPicker.Tag = value ? "Open" : null;
        }
    }

    private void OnRepositoryMenu(object sender, RoutedEventArgs e)
    {
        RegistryOpen = !RegistryOpen;
        if (RegistryOpen)
            _ = Dispatcher.InvokeAsync(() => AddRepositoryButton.Focus(), DispatcherPriority.Input);
    }

    private void OnRegistryMouseDown(object sender, MouseButtonEventArgs e)
    {
        if (RegistryOpen && !RepositoryPicker.IsMouseOver && !RepositoryPopupContent.IsMouseOver)
            RegistryOpen = false;
    }

    private void OnRegistryDeactivated(object? sender, EventArgs e)
    {
        if (RegistryOpen)
            RegistryOpen = false;
    }

    private void OnCloseRepositoryFlyout(object sender, MouseButtonEventArgs e) => RegistryOpen = false;

    private void OnRepositoryPopupKeyDown(object sender, KeyEventArgs e)
    {
        if (e.Key == Key.Escape && CommitEditorOverlay.Visibility == Visibility.Visible)
        {
            CloseExpandedEditor();
            e.Handled = true;
            return;
        }
        if (e.Key != Key.Escape || !RegistryOpen)
            return;
        RegistryOpen = false;
        RepositoryPicker.Focus();
        e.Handled = true;
    }

    private async void OnRegisteredRepositorySelected(object sender, RoutedEventArgs e)
    {
        if (sender is not Button { DataContext: RecentRepository entry })
            return;
        RegistryOpen = false;
        if (!await CheckGitAsync())
            return;
        var path = await Task.Run(() => Directory.Exists(entry.CheckoutPath) ? entry.CheckoutPath : entry.MainPath);
        if (SamePath(path, _repository?.CommandDirectory))
            return;
        await OpenPathAsync(path, resetTab: true);
    }

    private void OnRemoveRegistration(object sender, RoutedEventArgs e)
    {
        if (sender is not Button { DataContext: RecentRepository entry })
            return;
        _settings.Recent.RemoveAll(saved => SamePath(saved.CommonDirectory, entry.CommonDirectory));
        if (SamePath(entry.CommonDirectory, _repository?.CommonDirectory))
        {
            Cancel(_openRead);
            Cancel(_refreshRead);
            Cancel(_inventoryRead);
            Cancel(_authorRead);
            CloseExpandedEditor();
            ResetHistory();
            ResetPatch(ChangesPatchHost, "Select a changed file");
            _repository = null;
            _status = null;
            _hasStaged = false;
            _branches = [];
            _remotes = [];
            _worktrees = [];
            WithUpdate(() =>
            {
                BindWorktrees();
                UnstagedChangesList.ItemsSource = null;
                StagedChangesList.ItemsSource = null;
            });
            WorkspaceTabs.Visibility = Visibility.Collapsed;
            PreviewArea.Visibility = Visibility.Collapsed;
            WorkspaceDivider.Visibility = Visibility.Collapsed;
            RepositoryCommands.Visibility = Visibility.Collapsed;
            WorktreeControls.Visibility = Visibility.Collapsed;
            Welcome.Visibility = Visibility.Visible;
            Title = "Git Worktree Client";
        }
        BindRecent(_repository?.CommonDirectory);
        SetFooter($"Removed {entry.Caption} from the list");
        SaveSettings();
        UpdateControls();
    }

    private void UpdateSyncControls(bool ready, bool working)
    {
        var status = _status;
        var hasRemote = _remotes.Count != 0;
        var canPull = hasRemote && working && status is { Upstream: not null, Operation: null };
        var canPush = canPull && status is { Ahead: > 0, Behind: 0 };
        var requiresResolution = working && (status?.Operation != null || status is { Ahead: > 0, Behind: > 0 });
        _syncAction = requiresResolution ? SyncAction.Resolve
            : !hasRemote ? status == null ? SyncAction.None : SyncAction.Configure
            : canPush ? SyncAction.Push
            : canPull ? SyncAction.Pull
            : working && status is { Branch: not null, Head: not null } ? SyncAction.Publish
            : SyncAction.Fetch;

        SyncText.Text = status switch
        {
            null => working ? "Reading status…" : "",
            { Operation: not null } => "Operation in progress",
            { Ahead: > 0, Behind: > 0 } => $"↑ {status.Ahead:N0}   ↓ {status.Behind:N0}",
            { Ahead: > 0 } => $"↑ {status.Ahead:N0}",
            { Behind: > 0 } => $"↓ {status.Behind:N0}",
            { Upstream: not null } => "",
            { Branch: not null } => hasRemote ? "No upstream" : "Local only",
            _ => working ? "Detached HEAD" : "Bare repository"
        };
        SyncText.Visibility = _compactHeader || SyncText.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        SyncText.ToolTip = status?.Upstream is { } upstream
            ? $"{status.Ahead:N0} ahead · {status.Behind:N0} behind {upstream} at last fetch"
            : SyncText.Text;

        var label = _syncAction switch
        {
            SyncAction.Fetch => "Fetch",
            SyncAction.Pull => "Fetch & pull",
            SyncAction.Push => "Push",
            SyncAction.Publish => _compactHeader ? "Publish" : "Publish branch",
            SyncAction.Resolve => _compactHeader ? "Resolve" : "Resolve in terminal",
            SyncAction.Configure => "Add remote…",
            _ => ""
        };
        SyncGroup.Visibility = label.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        PrimarySyncButton.Content = label;
        PrimarySyncButton.IsEnabled = ready;
        FetchItem.Visibility = hasRemote && _syncAction != SyncAction.Fetch ? Visibility.Visible : Visibility.Collapsed;
        PullItem.Visibility = canPull && !requiresResolution && _syncAction != SyncAction.Pull
            ? Visibility.Visible : Visibility.Collapsed;
        RewriteRemoteItem.Visibility = canPull && !requiresResolution && status is { Head: not null, Branch: not null, Behind: > 0 } &&
            GitRepository.IsSmallRemoteRewrite(status.Ahead, status.Behind) ? Visibility.Visible : Visibility.Collapsed;
        RewriteSeparator.Visibility = RewriteRemoteItem.Visibility == Visibility.Visible &&
            (FetchItem.Visibility == Visibility.Visible || PullItem.Visibility == Visibility.Visible)
            ? Visibility.Visible : Visibility.Collapsed;
        var hasOptions = FetchItem.Visibility == Visibility.Visible || PullItem.Visibility == Visibility.Visible ||
            RewriteRemoteItem.Visibility == Visibility.Visible;
        SyncSeparator.Visibility = hasOptions ? Visibility.Visible : Visibility.Collapsed;
        SyncOptionsButton.Visibility = SyncSeparator.Visibility;
        SyncOptionsButton.IsEnabled = ready;
        PrimarySyncButton.ToolTip = _syncAction == SyncAction.Pull
            ? "Fetch and fast-forward this branch. Hold for fetch only."
            : hasOptions ? $"{label}. Hold for more sync options." : label;
    }

    private void OnPrimarySync(object sender, RoutedEventArgs e)
    {
        if (_syncHeld)
        {
            _syncHeld = false;
            return;
        }
        switch (_syncAction)
        {
            case SyncAction.Fetch: OnFetch(sender, e); break;
            case SyncAction.Pull: OnPull(sender, e); break;
            case SyncAction.Publish:
            case SyncAction.Push: OnPush(sender, e); break;
            case SyncAction.Resolve: OnTerminal(sender, e); break;
            case SyncAction.Configure: OnCurrentRemoteSettings(sender, e); break;
        }
    }

    private void OnHeaderSizeChanged(object sender, SizeChangedEventArgs e)
    {
        var compact = e.NewSize.Width < 840;
        if (_compactHeader == compact)
            return;
        _compactHeader = compact;
        WorktreePicker.Width = compact ? 128 : 183;
        BranchPicker.Width = compact ? 112 : 140;
        UpdateSyncControls(!_writing && _openRead == null, _repository?.WorktreePath != null);
    }

    private void OnWindowSizeChanged(object sender, SizeChangedEventArgs e) => ConstrainSidebar(e.NewSize.Width);

    private void ConstrainSidebar(double viewportWidth)
    {
        if (WorkspaceSideColumn == null || viewportWidth <= 0)
            return;
        WorkspaceSideColumn.MaxWidth = Math.Clamp(viewportWidth - WorkspaceDividerColumn.Width.Value - PreviewPaneColumn.MinWidth,
            WorkspaceSideColumn.MinWidth, 540);
    }

    private void OnSyncPressed(object sender, MouseButtonEventArgs e)
    {
        _syncHeld = false;
        if (SyncOptionsButton.IsVisible)
            _syncHoldTimer.Start();
    }

    private void OnSyncReleased(object sender, MouseButtonEventArgs e)
    {
        _syncHoldTimer.Stop();
        if (_syncHeld)
            e.Handled = true;
    }

    private void OnSyncLostCapture(object sender, MouseEventArgs e) => _syncHoldTimer.Stop();

    private void OnSyncKeyDown(object sender, KeyEventArgs e)
    {
        _syncHeld = false;
        if (e.Key == Key.Down && SyncOptionsButton.IsVisible && SyncOptionsButton.IsEnabled)
        {
            e.Handled = true;
            OpenSyncMenu();
        }
    }

    private void OnSyncOptions(object sender, RoutedEventArgs e) => OpenSyncMenu();

    private void OpenSyncMenu()
    {
        var menu = SyncOptionsButton.ContextMenu;
        menu.PlacementTarget = PrimarySyncButton;
        if (!menu.IsOpen)
        {
            menu.Closed += OnSyncMenuClosed;
            menu.IsOpen = true;
        }
    }

    private void OnSyncMenuClosed(object sender, RoutedEventArgs e)
    {
        ((ContextMenu)sender).Closed -= OnSyncMenuClosed;
        _syncHeld = false;
    }

    private void CanRefreshCommand(object sender, CanExecuteRoutedEventArgs e) =>
        e.CanExecute = !_closed && _repository != null && _openRead == null && !_writing;

    private void OnRefreshCommand(object sender, ExecutedRoutedEventArgs e) => OnRefresh(sender, e);

    private (Activity Kind, string Text) CurrentActivity()
    {
        if (_openRead is { IsCancellationRequested: false })
            return (Activity.Open, _openActivity ?? "Opening repository…");
        if (WorkspaceTabs.SelectedItem == HistoryTab)
        {
            if (_historyStart is { IsCancellationRequested: false } || _historyPaging)
                return (Activity.History, _historyQuery.Length == 0 ? "Loading commit history…" : "Searching commit messages…");
            if (_filesRead is { IsCancellationRequested: false })
                return (Activity.CommitFiles, "Reading files in this commit…");
        }
        if (_refreshRead is { IsCancellationRequested: false })
            return (Activity.Status, "Refreshing changes…");
        if (_revisionRead is { IsCancellationRequested: false })
            return (Activity.Revision, _revisionActivity ?? "Preparing remote rewrite…");
        return _writing && !_writeDetached ? (Activity.Write, _writeActivity ?? "Running Git…") : (Activity.None, "");
    }

    private void UpdateProgress(bool show = false)
    {
        if (_closed)
            return;
        var activity = CurrentActivity();
        if (activity.Kind == Activity.None)
        {
            _progressDelay.Stop();
            OperationProgress.Visibility = Visibility.Collapsed;
            OperationText.Visibility = Visibility.Collapsed;
            CancelOperationButton.Visibility = Visibility.Collapsed;
            FooterText.Visibility = Visibility.Visible;
        }
        else if (show || OperationProgress.Visibility == Visibility.Visible)
        {
            OperationText.Text = activity.Text;
            OperationText.Visibility = Visibility.Visible;
            OperationProgress.Visibility = Visibility.Visible;
            var finishesInBackground = activity.Kind == Activity.Write && _writeCancellation == null;
            CancelOperationButton.Content = finishesInBackground ? "Run in _background" : "_Cancel";
            CancelOperationButton.Visibility = Visibility.Visible;
            FooterText.Visibility = Visibility.Collapsed;
        }
        else if (!_progressDelay.IsEnabled)
        {
            _progressDelay.Start();
        }
    }

    private void OnCancelOperation(object sender, RoutedEventArgs e)
    {
        _openingPreview = null;
        switch (CurrentActivity().Kind)
        {
            case Activity.Open:
                Cancel(_openRead);
                WithUpdate(BindWorktrees);
                break;
            case Activity.Status: Cancel(_refreshRead); break;
            case Activity.History:
                HistorySearchTimer.Stop();
                _historyReadCanceled = true;
                ResetHistory();
                break;
            case Activity.CommitFiles: ClearCommitSelection(); break;
            case Activity.Revision: Cancel(_revisionRead); break;
            case Activity.Write:
                if (_writeCancellation != null)
                    Cancel(_writeCancellation);
                else
                {
                    _writeDetached = true;
                    SetFooter("Git is finishing the operation in the background");
                    UpdateProgress();
                    return;
                }
                break;
            default: return;
        }
        SetFooter("Cancelled");
        UpdateProgress();
    }
}
