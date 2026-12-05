using System.ComponentModel;
using System.Diagnostics;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Chrome;
using Avalonia.Controls.Primitives;
using Avalonia.Input;
using Avalonia.Markup.Xaml;
using Avalonia.Media;
using Avalonia.Threading;
using GitWorktreeClient.Desktop.Platform;
using GitWorktreeClient.Desktop.Views;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop;

public sealed partial class MainWindow : Window
{
    private static readonly TimeSpan ProgressDelay = TimeSpan.FromMilliseconds(150);
    private readonly DispatcherTimer _busy;
    private bool _syncing;

    public MainWindow() : this(null) { }

    internal MainWindow(ComparisonService? comparisons)
    {
        InitializeComponent();
        Workspace.Diagnostics.PerfTrace.Phase("window-xaml-loaded");
        Controller = new WorkspaceController(new AvaloniaUiDispatcher(), new SystemGitDiscovery(), comparisons);
        Controller.Prepare();
        DataContext = Controller;

        ChangesComparison.Bind(Controller.Changes.Comparison);
        HistoryComparison.Bind(Controller.History.Comparison);
        ChangesComparison.OptionsChanged += () => Controller.Changes.Reveal();
        HistoryComparison.OptionsChanged += () => Controller.History.SelectFile(Controller.History.SelectedFile);

        Tabs.SelectedIndex = 0;
        Tabs.SelectionChanged += (_, _) =>
        {
            if (_syncing)
                return;
            var view = Tabs.SelectedIndex == 1 ? WorkspaceView.History : WorkspaceView.Changes;
            Workspace.Diagnostics.PerfTrace.Phase("tab-selected");
            ShowView(view);
            Controller.SetView(view);
            Workspace.Diagnostics.PerfTrace.Phase("tab-handled");
        };
        UnstagedList.SelectionChanged += (_, _) => OnChangeSelected(UnstagedList, StagedList);
        StagedList.SelectionChanged += (_, _) => OnChangeSelected(StagedList, UnstagedList);
        CommitList.SelectionChanged += (_, _) =>
        {
            // A null selection comes from the list rebinding its items, not from the user.
            if (!_syncing && CommitList.SelectedItem is CommitItem commit)
                Controller.History.SelectCommit(commit);
        };
        CommitFiles.SelectionChanged += (_, _) =>
        {
            if (!_syncing && CommitFiles.SelectedItem is FileItem file)
                Controller.History.SelectFile(file);
        };

        Controller.PropertyChanged += OnControllerChanged;
        Controller.Changes.PropertyChanged += OnChangesChanged;
        Controller.History.PropertyChanged += OnHistoryChanged;

        _busy = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(30) };
        _busy.Tick += (_, _) => UpdateBusy();
        ConfigureChrome();
        UpdateCounts();
        Controller.Opened += SchedulePrewarm;
    }

    /// <summary>
    /// After the first diff has had time to show, lay out the hidden History pane once (transparent and not
    /// hit-testable) so its templates are applied before the first switch, not during it.
    /// </summary>
    private void SchedulePrewarm()
    {
        Controller.Opened -= SchedulePrewarm;
        var timer = new DispatcherTimer(DispatcherPriority.Background) { Interval = TimeSpan.FromMilliseconds(400) };
        timer.Tick += (_, _) =>
        {
            timer.Stop();
            PrewarmHistory();
        };
        timer.Start();
    }

    private void PrewarmHistory()
    {
        if (Controller.View == WorkspaceView.History)
            return;
        Control[] panes = [Get<Grid>("HistoryPane"), HistoryComparison];
        foreach (var pane in panes)
        {
            pane.Opacity = 0;
            pane.IsHitTestVisible = false;
            pane.IsVisible = true;
        }
        RequestAnimationFrame(_ => Dispatcher.UIThread.Post(() =>
        {
            var history = Controller.View == WorkspaceView.History;
            foreach (var pane in panes)
            {
                pane.IsVisible = history;
                pane.Opacity = 1;
                pane.IsHitTestVisible = true;
            }
        }, DispatcherPriority.Background));
    }

    public WorkspaceController Controller { get; }

    public ComparisonPane ActiveComparison => Controller.View == WorkspaceView.History ? HistoryComparison : ChangesComparison;

    private T Get<T>(string name) where T : Control => this.FindControl<T>(name)!;

    /// <summary>Switches the visible sidebar pane and comparison at once, in the same frame as the tab.</summary>
    private void ShowView(WorkspaceView view)
    {
        var history = view == WorkspaceView.History;
        Get<DockPanel>("ChangesPane").IsVisible = !history;
        Get<Grid>("HistoryPane").IsVisible = history;
        ChangesComparison.IsVisible = !history;
        HistoryComparison.IsVisible = history;
    }

    private void OnChangeSelected(ListBox list, ListBox other)
    {
        if (_syncing)
            return;
        if (list.SelectedItem is FileItem item)
        {
            _syncing = true;
            other.SelectedItem = null;
            _syncing = false;
            Controller.Changes.Select(item);
        }
    }

    private void OnControllerChanged(object? sender, PropertyChangedEventArgs e)
    {
        switch (e.PropertyName)
        {
            case nameof(WorkspaceController.Session):
                UpdateSync();
                UpdateCounts();
                if (Controller.Session is { } session)
                    Title = $"{session.RepositoryName} · Git Worktree Client";
                break;
            case nameof(WorkspaceController.IsOpening):
                UpdateBusy();
                break;
            case nameof(WorkspaceController.Error):
                Get<TextBlock>("StatusText").Foreground = Controller.Error != null
                    ? (IBrush)this.FindResource(ActualThemeVariant, "GwcChromeDanger")!
                    : (IBrush)this.FindResource(ActualThemeVariant, "GwcChromeMuted")!;
                break;
        }
    }

    private void OnChangesChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName is nameof(ChangesWorkflow.Unstaged) or nameof(ChangesWorkflow.Staged))
            UpdateCounts();
        if (e.PropertyName == nameof(ChangesWorkflow.Selected))
        {
            var selected = Controller.Changes.Selected;
            _syncing = true;
            try
            {
                UnstagedList.SelectedItem = selected is { Staged: false } ? selected : null;
                StagedList.SelectedItem = selected is { Staged: true } ? selected : null;
            }
            finally { _syncing = false; }
        }
    }

    private void OnHistoryChanged(object? sender, PropertyChangedEventArgs e)
    {
        _syncing = true;
        try
        {
            switch (e.PropertyName)
            {
                case nameof(HistoryWorkflow.SelectedCommit):
                    CommitList.SelectedItem = Controller.History.SelectedCommit;
                    break;
                case nameof(HistoryWorkflow.SelectedFile):
                    CommitFiles.SelectedItem = Controller.History.SelectedFile;
                    break;
                case nameof(HistoryWorkflow.IsLoadingCommits):
                case nameof(HistoryWorkflow.IsLoadingFiles):
                    UpdateBusy();
                    break;
            }
        }
        finally { _syncing = false; }
    }

    private void UpdateCounts()
    {
        var changes = Controller.Changes;
        Get<TextBlock>("ChangesCount").Text = changes.Count.ToString("N0");
        Get<TextBlock>("UnstagedCount").Text = changes.Unstaged.Count.ToString("N0");
        Get<TextBlock>("StagedCount").Text = changes.Staged.Count.ToString("N0");
        var hasStaged = changes.Staged.Count > 0;
        Get<Grid>("StagedHeader").IsVisible = hasStaged;
        StagedList.IsVisible = hasStaged;
        var commit = Get<Button>("CommitButton");
        commit.Content = hasStaged ? $"Commit {changes.Staged.Count:N0} file{(changes.Staged.Count == 1 ? "" : "s")}" : "Commit";
    }

    private void UpdateSync()
    {
        var status = Controller.Session?.Status;
        var (verb, icon, counts) = status switch
        {
            null => ("Fetch", "IconFetch", ""),
            { Upstream: null, Branch: not null } => ("Publish", "IconPublish", ""),
            { Behind: > 0 } s => ("Pull", "IconPull", s.Ahead > 0 ? $"↑{s.Ahead} ↓{s.Behind}" : $"↓{s.Behind}"),
            { Ahead: > 0 } s => ("Push", "IconPush", $"↑{s.Ahead}"),
            _ => ("Fetch", "IconFetch", "")
        };
        Get<TextBlock>("SyncVerb").Text = verb;
        Get<TextBlock>("SyncCounts").Text = counts;
        Get<Controls.Icon>("SyncIcon").Data = (Geometry)this.FindResource(icon)!;
        ToolTip.SetTip(Get<Button>("SyncButton"), status?.Upstream is { } upstream ? $"{verb} · {upstream}" : verb);
    }

    /// <summary>The status-row progress bar appears only after an operation has run for 150 ms.</summary>
    private void UpdateBusy()
    {
        var busy = Controller.IsOpening || Controller.History.IsLoadingCommits || Controller.History.IsLoadingFiles;
        var bar = Get<ProgressBar>("BusyBar");
        if (!busy)
        {
            _busy.Stop();
            bar.IsVisible = false;
            return;
        }
        var since = Controller.IsOpening ? Controller.ActivitySince : Stopwatch.GetTimestamp();
        if (Stopwatch.GetElapsedTime(since) >= ProgressDelay || bar.IsVisible)
            bar.IsVisible = true;
        else if (!_busy.IsEnabled)
            _busy.Start();
    }

    /// <summary>Selects the History or Changes tab as a user would (the bench drives this through input).</summary>
    public void SelectView(WorkspaceView view) => Tabs.SelectedIndex = view == WorkspaceView.History ? 1 : 0;

    private void ConfigureChrome()
    {
        var chrome = WindowChrome.Current;
        var caption = Get<StackPanel>("CaptionButtons");
        var drag = Get<Border>("DragRegion");
        if (chrome.Kind == ChromeKind.SystemFrame)
        {
            caption.IsVisible = false;
            return;
        }

        ExtendClientAreaToDecorationsHint = true;
        ExtendClientAreaTitleBarHeightHint = 44;
        if (chrome.Kind == ChromeKind.NativeLeft)
        {
            // macOS: native traffic lights at the left; the repository chip starts after them.
            WindowDecorations = WindowDecorations.Full;
            caption.IsVisible = false;
            Get<Button>("RepositoryChip").Margin = new Thickness(chrome.LeadingInset, 0, 7, 0);
        }
        else
        {
            // Windows (and Linux with client decorations): our own 46 x 44 buttons. The roles give the
            // platform non-client hit-testing, so snap layouts work on the maximize button.
            WindowDecorations = WindowDecorations.BorderOnly;
            WindowDecorationProperties.SetElementRole(Get<Button>("MinimizeButton"), WindowDecorationsElementRole.MinimizeButton);
            WindowDecorationProperties.SetElementRole(Get<Button>("MaximizeButton"), WindowDecorationsElementRole.MaximizeButton);
            WindowDecorationProperties.SetElementRole(Get<Button>("CloseButton"), WindowDecorationsElementRole.CloseButton);
            Get<Button>("MinimizeButton").Click += (_, _) => WindowState = WindowState.Minimized;
            Get<Button>("MaximizeButton").Click += (_, _) =>
                WindowState = WindowState == WindowState.Maximized ? WindowState.Normal : WindowState.Maximized;
            Get<Button>("CloseButton").Click += (_, _) => Close();
        }
        WindowDecorationProperties.SetElementRole(drag, WindowDecorationsElementRole.TitleBar);
        WindowDecorationProperties.SetElementRole(Get<Border>("TitleBackground"), WindowDecorationsElementRole.TitleBar);
    }
}
