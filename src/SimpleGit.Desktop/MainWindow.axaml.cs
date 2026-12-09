using System.ComponentModel;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using SimpleGit.Desktop.Input;
using SimpleGit.Desktop.Platform;
using SimpleGit.Desktop.Views;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Comparison;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Settings;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop;

/// <summary>
/// The main window: a thin host that builds the <see cref="ShellViewModel"/>, places the views, applies the platform
/// chrome, routes keyboard shortcuts and pane focus (F6), and keeps the comparison in step with the visible tab.
/// </summary>
public sealed partial class MainWindow : Window, ICommandHost
{
    private PixelPoint _normalPosition;
    private Size _normalSize;
    private bool _closeApproved;
    // Until the user types or clicks, the first open (or the Welcome view) places focus in the active view.
    private bool _initialFocusPending = true;

    /// <summary>For the XAML previewer only: a shell with throwaway settings.</summary>
    public MainWindow() : this(PreviewSettings(), Task.CompletedTask, null, null) { }

    internal MainWindow(SettingsStore settings, Task settingsLoaded, ComparisonService? comparisons, ThemePreference? theme,
        StartupRead? startup = null, IGitDiscovery? git = null)
    {
        var platform = PlatformServicesFactory.Create(() => this, theme ?? (settingsLoaded.IsCompleted ? settings.Current.Theme : ThemePreference.System), git);
        Shell = new ShellViewModel(new AvaloniaUiDispatcher(), platform, settings, settingsLoaded, comparisons);
        CommandBinder.Fallback = Shell.Commands;
        InitializeComponent();
        Workspace.Diagnostics.PerfTrace.Phase("window-xaml-loaded");
        if (startup != null)
            Shell.Workspace.UseStartupRead(startup);
        Shell.Workspace.Prepare();
        DataContext = Shell;

        TitleBar.Attach(Shell.Title, Shell.Commands);
        Sidebar.Attach(Shell);
        DialogLayer.Attach(Shell.Dialogs);
        ChangesComparison.Bind(Shell.Changes.Comparison);
        HistoryComparison.Bind(Shell.History.Comparison);
        StashComparison.Bind(Shell.Stashes.Comparison);
        ChangesComparison.OptionsChanged += () => Shell.Changes.Reveal();
        HistoryComparison.OptionsChanged += () => Shell.History.SelectFile(Shell.History.SelectedFile);
        StashComparison.OptionsChanged += () => Shell.Stashes.SelectFile(Shell.Stashes.SelectedFile);
        // The stash pane covers the Changes lists: its comparison takes the Changes comparison's place.
        Shell.Stashes.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(StashWorkflow.Page))
                ShowComparison(Shell.Workspace.View);
        };
        // A submodule shows its commits in the comparison's place.
        SubmoduleDetail.Attach(Shell.Submodules.Detail);
        Shell.Submodules.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(SubmodulesWorkflow.DetailVisible))
                ShowComparison(Shell.Workspace.View);
        };

        Sidebar.ViewSelected += view =>
        {
            Workspace.Diagnostics.PerfTrace.Phase("tab-selected");
            ShowView(view);
            Shell.Workspace.SetView(view);
            Workspace.Diagnostics.PerfTrace.Phase("tab-handled");
        };
        Shell.Workspace.PropertyChanged += OnWorkspaceChanged;
        KeyboardShortcuts.Attach(this, Shell.Commands, Shell.Dialogs);
        AttachDesktopCommands();
        WindowChromeAdapter.Apply(this, TitleBar.ChromeParts(ChromeBand) with { AppIcon = AppIconButton, StatusLeading = StatusBar.Location });
        RestoreLayout(settingsLoaded.IsCompleted ? settings.Current : null);
        Root.ColumnDefinitions[0].PropertyChanged += (_, e) =>
        {
            if (e.Property == ColumnDefinition.WidthProperty)
                TitleBar.SidebarWidth = StatusBar.SidebarWidth = Root.ColumnDefinitions[0].Width.Value;
        };
        PropertyChanged += (_, e) =>
        {
            if (e.Property == WindowStateProperty || e.Property == BoundsProperty)
                RememberNormalBounds();
        };
        PositionChanged += (_, _) => RememberNormalBounds();
        Closing += OnClosing;
        // Core's Git instances stop their helper processes and close their handles (drafts are written first).
        Closed += (_, _) => Shell.Shutdown();
        Activated += (_, _) => Shell.WindowActivated();
        Deactivated += (_, _) => Shell.WindowDeactivated();
        Shell.Workspace.Opened += SchedulePrewarm;
        AddHandler(KeyDownEvent, (_, _) => _initialFocusPending = false, RoutingStrategies.Tunnel, handledEventsToo: true);
        AddHandler(PointerPressedEvent, (_, _) => _initialFocusPending = false, RoutingStrategies.Tunnel, handledEventsToo: true);
        Shell.Workspace.Opened += PlaceInitialFocus;
        Opened += (_, _) =>
        {
            FitToScreen();
            FitAgainWhenFramed();
            Shell.UiScale = RenderScaling;
        };
        // The display scale, for Copy diagnostics.
        ScalingChanged += (_, _) => Shell.UiScale = RenderScaling;
        Shell.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(ShellViewModel.ShowWelcome) && Shell.ShowWelcome)
                PlaceInitialFocus();
        };
    }

    /// <summary>
    /// Start-up focus (QA Linux D3: it sat on the repository chip, so Space opened the repository flyout): the active
    /// view's list (Unstaged, or Staged when only it has rows; the commit list in History), the view tabs when the
    /// checkout has no changes, or the Welcome view's first action; focused without the keyboard ring, which shows once
    /// the keyboard is used. Tried on each layout pass until the target exists (the rows arrive after the open, however
    /// long the read takes on a busy machine), and only until the user types or clicks.
    /// </summary>
    private void PlaceInitialFocus()
    {
        if (!_initialFocusPending || _initialFocusStarted != 0)
            return;
        _initialFocusStarted = System.Diagnostics.Stopwatch.GetTimestamp();
        LayoutUpdated += TryInitialFocus;
        TryInitialFocus(null, EventArgs.Empty);
    }

    private long _initialFocusStarted;

    private void TryInitialFocus(object? sender, EventArgs e)
    {
        // Bounded by what the user does, not by a clock: a slow first read must not leave focus nowhere. The limit only
        // stops a window nobody touches from checking for ever.
        if (!_initialFocusPending || System.Diagnostics.Stopwatch.GetElapsedTime(_initialFocusStarted) > TimeSpan.FromMinutes(2))
        {
            _initialFocusPending = false;
            LayoutUpdated -= TryInitialFocus;
            return;
        }
        // Placed once; placed again only if it was lost (the first rows are replaced when the page completes), never
        // taken from something else this window focused meanwhile (a dialog at start-up). Focus in another main window
        // does not count as placed here: the focus manager is shared by every window of the process.
        var focused = FocusManager?.GetFocusedElement();
        var elsewhere = focused is Visual visual && TopLevel.GetTopLevel(visual) is Window other && !ReferenceEquals(other, this);
        if (focused is not (null or Window) && !elsewhere)
            return;
        if (InitialFocusTarget() is { IsEffectivelyVisible: true, IsEffectivelyEnabled: true } target)
            target.Focus(NavigationMethod.Unspecified);
    }

    /// <summary>The control that takes start-up focus, or null while it does not exist yet.</summary>
    private Control? InitialFocusTarget()
    {
        if (Shell.ShowWelcome)
            return Welcome.FocusTarget;
        if (Shell.Workspace.Session == null || Shell.Workspace.IsOpening)
            return null;
        if (Shell.Workspace.View == WorkspaceView.History)
        {
            var commits = Sidebar.History.CommitList;
            // The rows arrive after the open; a history with none gets the tabs once its first page has been read and
            // is empty (the read's own state, not a delay: on a busy machine the read can start seconds after the open).
            return commits.ItemCount > 0 ? Row(commits)
                : Shell.History is { Page: not null, IsLoadingCommits: false, Commits.Count: 0 } ? Sidebar.Tabs.ContainerFromIndex(1) : null;
        }
        var changes = Sidebar.Changes;
        if (changes.UnstagedList is { ItemCount: > 0, IsEffectivelyVisible: true } unstaged)
            return Row(unstaged);
        if (changes.StagedList is { ItemCount: > 0, IsEffectivelyVisible: true } staged)
            return Row(staged);
        // No changes: the view tabs (nothing in the list to act on).
        return Sidebar.Tabs.ContainerFromIndex(0);

        static Control? Row(ListBox list) =>
            (list.SelectedItem != null ? list.ContainerFromItem(list.SelectedItem) : null) ?? list.ContainerFromIndex(0);
    }

    public ShellViewModel Shell { get; }

    CommandRegistry? ICommandHost.Commands => Shell.Commands;

    /// <summary>The workspace (bench driver and shots).</summary>
    public WorkspaceController Controller => Shell.Workspace;

    // Parts the bench driver drives with real input.
    internal TabStrip Tabs => Sidebar.Tabs;
    internal TabStripItem ChangesTab => Sidebar.ChangesTab;
    internal TabStripItem HistoryTab => Sidebar.HistoryTab;
    internal ListBox UnstagedList => Sidebar.Changes.UnstagedList;
    internal ListBox CommitFiles => Sidebar.History.CommitFiles;

    public ComparisonPane ActiveComparison => Shell.Workspace.View == WorkspaceView.History ? HistoryComparison
        : Shell.Stashes.IsOpen ? StashComparison : ChangesComparison;

    private static SettingsStore PreviewSettings() =>
        new(new SettingsLocation(Path.Combine(Path.GetTempPath(), "SimpleGitDesktop-preview", "settings.json")));

    /// <summary>Selects the History or Changes tab as a user would (the bench drives this through input).</summary>
    public void SelectView(WorkspaceView view) => Sidebar.Tabs.SelectedIndex = view == WorkspaceView.History ? 1 : 0;

    /// <summary>Switches the visible sidebar pane and comparison at once, in the same frame as the tab.</summary>
    private void ShowView(WorkspaceView view)
    {
        Sidebar.ShowView(view);
        ShowComparison(view);
    }

    /// <summary>The comparison of the visible pane: History's, the open stash's, or the Changes comparison.</summary>
    private void ShowComparison(WorkspaceView view)
    {
        var history = view == WorkspaceView.History;
        var stash = !history && Shell.Stashes.IsOpen;
        var submodule = !history && !stash && Shell.Submodules.DetailVisible;
        ChangesComparison.IsVisible = !history && !stash && !submodule;
        HistoryComparison.IsVisible = history;
        StashComparison.IsVisible = stash;
        SubmoduleDetail.IsVisible = submodule;
        Shell.Commands[HistoryCommands.PreviousChange].Refresh();
        Shell.Commands[HistoryCommands.NextChange].Refresh();
    }

    private void OnWorkspaceChanged(object? sender, PropertyChangedEventArgs e)
    {
        switch (e.PropertyName)
        {
            case nameof(WorkspaceController.View):
                // Ctrl+1 / Ctrl+2 change the view through the command; keep the tab and panes in step.
                if (Sidebar.View != Shell.Workspace.View)
                    ShowView(Shell.Workspace.View);
                break;
            case nameof(WorkspaceController.Session):
                Title = Shell.Workspace.Session is { } session ? $"{session.RepositoryName} · Simple Git Desktop" : "Simple Git Desktop";
                break;
        }
    }

    // ------------------------------------------------------------------ commands that need the window

    private void AttachDesktopCommands()
    {
        var commands = Shell.Commands;
        commands[WorkspaceCommands.NextPane].SetHandler(_ => MovePaneFocus(1));
        commands[WorkspaceCommands.PreviousPane].SetHandler(_ => MovePaneFocus(-1));
        commands[HistoryCommands.PreviousChange].SetHandler(_ => ActiveComparison.PreviousChangeInDiff(),
            _ => ActiveComparison.Position is var (current, total) && total > 0 && current > 1);
        commands[HistoryCommands.NextChange].SetHandler(_ => ActiveComparison.NextChangeInDiff(),
            _ => ActiveComparison.Position is var (current, total) && total > 0 && current < total);
        foreach (var pane in new[] { ChangesComparison, HistoryComparison, StashComparison })
            pane.PositionChanged += () =>
            {
                if (pane.IsVisible)
                {
                    commands[HistoryCommands.PreviousChange].Refresh();
                    commands[HistoryCommands.NextChange].Refresh();
                }
            };
    }

    /// <summary>F6 / Shift+F6: title → sidebar → comparison (or the welcome actions when nothing is open).</summary>
    private void MovePaneFocus(int direction)
    {
        var submodule = SubmoduleDetail.IsVisible;
        Control[] panes = Shell.ShowWelcome
            ? [TitleBar.FocusTarget, Welcome.FocusTarget]
            : [TitleBar.FocusTarget, Sidebar.FocusTarget, submodule ? SubmoduleDetail.FocusTarget : ActiveComparison.Diff];
        var containers = Shell.ShowWelcome
            ? new Control[] { TitleBar, Welcome }
            : [TitleBar, Sidebar, submodule ? SubmoduleDetail : ActiveComparison];
        var current = Array.FindIndex(containers, pane => pane.IsKeyboardFocusWithin);
        var next = current < 0 ? (direction > 0 ? 0 : panes.Length - 1) : (current + direction + panes.Length) % panes.Length;
        for (var attempt = 0; attempt < panes.Length; attempt++)
        {
            var target = panes[(next + attempt * direction + panes.Length * 2) % panes.Length];
            if (target.IsEffectivelyVisible && target.IsEffectivelyEnabled && FocusInto(target))
                return;
        }
    }

    /// <summary>Focuses a pane's target; a list takes focus on its selected (or first) row, as keyboard users expect.</summary>
    private static bool FocusInto(Control target)
    {
        if (target is ListBox list)
        {
            var row = (list.SelectedItem != null ? list.ContainerFromItem(list.SelectedItem) : null) ?? list.ContainerFromIndex(0);
            if (row != null && row.Focus(NavigationMethod.Tab))
                return true;
        }
        return target.Focus(NavigationMethod.Tab);
    }

    // ------------------------------------------------------------------ layout persistence

    private void RestoreLayout(AppSettings? settings)
    {
        if (settings?.SidebarWidth is { } width)
        {
            var clamped = Math.Clamp(width, 258, 540);
            Root.ColumnDefinitions[0].Width = new GridLength(clamped);
            TitleBar.SidebarWidth = StatusBar.SidebarWidth = clamped;
        }
        if (settings?.Window is not { } placement || placement.Width < MinWidth || placement.Height < MinHeight)
            return;
        var position = new PixelPoint((int)placement.X, (int)placement.Y);
        var visible = Screens.All.Any(screen => screen.WorkingArea.Contains(position + new PixelPoint(40, 20)));
        if (!visible)
            return;
        WindowStartupLocation = WindowStartupLocation.Manual;
        Position = position;
        Width = placement.Width;
        Height = placement.Height;
        if (placement.Maximized)
            WindowState = WindowState.Maximized;
    }

    /// <summary>
    /// Fits the window to the working area of the screen it opened on (QA Linux D11): the 1040×608 minimum and the size
    /// shrink to a smaller working area (a high scale on a small screen) and the window moves inside it.
    /// </summary>
    private void FitToScreen()
    {
        if (WindowState != WindowState.Normal || (Screens.ScreenFromWindow(this) ?? Screens.Primary) is not { } screen)
            return;
        var scale = screen.Scaling > 0 ? screen.Scaling : 1;
        var area = screen.WorkingArea;
        // A frame the system draws (Linux by default) takes its title bar and borders from the working area: the
        // window's own size is what is left, so its bottom edge is not pushed below the screen.
        _fittedFrame = FrameExtents();
        FitToWorkArea(new Rect(area.X / scale, area.Y / scale, Math.Max(0, area.Width / scale - _fittedFrame.Width),
            Math.Max(0, area.Height / scale - _fittedFrame.Height)), scale);
    }

    private Size _fittedFrame;

    /// <summary>
    /// The size the system frame adds around the window, in device-independent pixels; zero where the app draws its
    /// own title, and until the window manager has published the frame (it does so after the window is shown).
    /// </summary>
    private Size FrameExtents()
    {
        if (Platform.WindowChrome.Current.Kind != ChromeKind.SystemFrame ||
            TryGetPlatformHandle() is not { HandleDescriptor: "XID" } handle ||
            Platform.X11Frame.Extents(handle.Handle) is not { } frame)
            return default;
        var scale = RenderScaling > 0 ? RenderScaling : 1;
        return new Size((frame.Left + frame.Right) / scale, (frame.Top + frame.Bottom) / scale);
    }

    /// <summary>
    /// Under a system frame the frame's size is known only once the window manager has decorated the window: look for
    /// it for a few seconds after the window opens and fit once more when it arrives.
    /// </summary>
    private void FitAgainWhenFramed()
    {
        if (Platform.WindowChrome.Current.Kind != ChromeKind.SystemFrame)
            return;
        var tries = 0;
        DispatcherTimer.Run(() =>
        {
            if (!IsVisible || ++tries > 40)
                return false;
            var frame = FrameExtents();
            if (frame == default)
                return true;
            if (frame != _fittedFrame)
                FitToScreen();
            return false;
        }, TimeSpan.FromMilliseconds(100));
    }

    /// <summary>Applies <see cref="WindowSizing.Fit"/> for a working area in device-independent pixels.</summary>
    internal void FitToWorkArea(Rect area, double scale = 1)
    {
        var fit = WindowSizing.Fit(Width, Height, Position.X / scale, Position.Y / scale, area.X, area.Y, area.Width, area.Height);
        MinWidth = fit.MinWidth;
        MinHeight = fit.MinHeight;
        Width = fit.Width;
        Height = fit.Height;
        var position = new PixelPoint((int)Math.Round(fit.X * scale), (int)Math.Round(fit.Y * scale));
        if (position != Position)
            Position = position;
    }

    private void RememberNormalBounds()
    {
        if (WindowState != WindowState.Normal)
            return;
        _normalPosition = Position;
        _normalSize = new Size(Width, Height);
    }

    private void OnClosing(object? sender, WindowClosingEventArgs e)
    {
        // One rule (inconsistency 20, Header.CloseGuard): cancellable work is cancelled; a write that must finish
        // finishes first and the window then closes by itself. Every close goes through the guard (the caption button,
        // Alt+F4, the taskbar, Quit, a programmatic Close) except the guard's own final close.
        if (!_closeApproved && Shell.Title.Actions?.CloseGuard is { } guard && !guard.RequestClose(CloseApproved))
        {
            e.Cancel = true;
            return;
        }
        if (_normalSize.Width >= MinWidth)
            Shell.SaveLayout(new WindowPlacement(_normalPosition.X, _normalPosition.Y, _normalSize.Width, _normalSize.Height,
                WindowState == WindowState.Maximized), Root.ColumnDefinitions[0].Width.Value);
        // The write runs on a worker; wait briefly so the last change is on disk before the process ends.
        Shell.Settings.FlushAsync().Wait(TimeSpan.FromSeconds(2));
    }

    /// <summary>The guard's final close, once no write that must finish is running.</summary>
    private void CloseApproved()
    {
        _closeApproved = true;
        Close();
    }

    // ------------------------------------------------------------------ History pre-layout at idle

    /// <summary>
    /// After the first diff has had time to show, lay out the hidden History pane once (transparent and not
    /// hit-testable) so its templates are applied before the first switch, not during it.
    /// </summary>
    private void SchedulePrewarm()
    {
        Shell.Workspace.Opened -= SchedulePrewarm;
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
        if (Shell.Workspace.View == WorkspaceView.History)
            return;
        Control[] panes = [Sidebar.History, HistoryComparison];
        foreach (var pane in panes)
        {
            pane.Opacity = 0;
            pane.IsHitTestVisible = false;
            pane.IsVisible = true;
        }
        RequestAnimationFrame(_ => Dispatcher.UIThread.Post(() =>
        {
            var history = Shell.Workspace.View == WorkspaceView.History;
            foreach (var pane in panes)
            {
                pane.IsVisible = history;
                pane.Opacity = 1;
                pane.IsHitTestVisible = true;
            }
        }, DispatcherPriority.Background));
    }
}
