using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using GitWorktreeClient.Desktop.Controls;
using GitWorktreeClient.Desktop.Input;
using GitWorktreeClient.Desktop.Platform;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Shell;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>
/// Title row: repository, worktree and branch chips with their flyouts, the sync button and its menu, settings and
/// the window controls. The sync menu opens from the chevron segment, from Down or Alt+Down on the primary segment,
/// and from <see cref="RepositoryCommands.ShowSyncMenu"/>; there is no hold-to-open timing. Owner: header feature.
/// </summary>
public sealed partial class TitleBar : UserControl
{
    private SelectorFlyout? _repositories;
    private SelectorFlyout? _worktrees;
    private SelectorFlyout? _branches;
    private MenuFlyout? _syncMenu;
    private CommandRegistry? _commands;
    private MenuItem? _pushItem;

    public TitleBar()
    {
        InitializeComponent();
    }

    /// <summary>Width of the repository chip's column: follows the sidebar.</summary>
    public double SidebarWidth
    {
        get => Columns.ColumnDefinitions[0].Width.Value;
        set => Columns.ColumnDefinitions[0].Width = new GridLength(value);
    }

    public SelectorFlyout? RepositoryFlyout => _repositories;
    public SelectorFlyout? WorktreeFlyout => _worktrees;
    public SelectorFlyout? BranchFlyout => _branches;

    /// <summary>The parts the platform chrome adapter needs.</summary>
    public ChromeParts ChromeParts(Control band) =>
        new(band, DragRegion, CaptionButtons, MinimizeButton, MaximizeButton, CloseButton, RepositoryChip);

    /// <summary>Connects the flyouts, the sync menu and the selector commands.</summary>
    public void Attach(TitleBarViewModel model, CommandRegistry commands)
    {
        DataContext = model;
        _commands = commands;
        _repositories = new SelectorFlyout(RepositoryChip, model.Repositories);
        _worktrees = new SelectorFlyout(WorktreeChip, model.Worktrees);
        _branches = new SelectorFlyout(BranchChip, model.Branches);
        commands[RepositoryCommands.ShowRepositories].SetHandler(_ => _repositories.Show(), _ => model.CanSwitch);
        commands[RepositoryCommands.ShowWorktrees].SetHandler(_ => _worktrees.Show(), _ => model.CanSwitch && model.HasSession);
        commands[RepositoryCommands.ShowBranches].SetHandler(_ => _branches.Show(), _ => model.CanSwitchBranch && model.ShowBranch);
        commands[RepositoryCommands.ShowSyncMenu].SetHandler(_ => ShowSyncMenu(), _ => model.Sync.IsVisible);
        model.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(TitleBarViewModel.CanSwitchBranch) or nameof(TitleBarViewModel.ShowBranch))
                commands[RepositoryCommands.ShowBranches].Refresh();
        };
        model.Sync.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(SyncViewModel.IsVisible))
                commands[RepositoryCommands.ShowSyncMenu].Refresh();
        };

        _syncMenu = new MenuFlyout { Placement = PlacementMode.BottomEdgeAlignedRight, VerticalOffset = 4 };
        foreach (var command in model.Sync.MenuItems)
        {
            if (command == null)
            {
                _syncMenu.Items.Add(new Separator());
                continue;
            }
            var item = new MenuItem();
            CommandBinder.SetCommand(item, command.Id);
            if (command.Id == RepositoryCommands.Push)
                _pushItem = item;
            _syncMenu.Items.Add(item);
        }
        // "Push" reads "Publish…" for a branch without an upstream: the header follows the command's label.
        _syncMenu.Opening += (_, _) =>
        {
            if (_pushItem != null && _commands != null)
                _pushItem.Header = _commands.AccessText(_commands[RepositoryCommands.Push]);
        };
        _syncMenu.Opened += (_, _) => SyncMenuButton.Classes.Set("open", true);
        _syncMenu.Closed += (_, _) =>
        {
            SyncMenuButton.Classes.Set("open", false);
            // Focus goes back to the sync button the menu came from (keyboard users keep their place).
            Dispatcher.UIThread.Post(() =>
            {
                if (TopLevel.GetTopLevel(this)?.FocusManager?.GetFocusedElement() is not MenuItem &&
                    SyncButton.IsEffectivelyVisible && !IsKeyboardFocusWithin)
                    SyncButton.Focus(NavigationMethod.Tab);
            }, DispatcherPriority.Background);
        };
        // R32: the Down arrow on the primary sync button opens the menu; Alt+Down too (split-button convention).
        foreach (var button in new[] { SyncButton, SyncMenuButton })
            button.AddHandler(KeyDownEvent, (_, e) =>
            {
                if (e.Key == Key.Down && e.KeyModifiers is KeyModifiers.None or KeyModifiers.Alt)
                {
                    e.Handled = true;
                    ShowSyncMenu();
                }
            }, RoutingStrategies.Tunnel);
    }

    /// <summary>Opens the sync menu under the title, right edges aligned with the whole sync button.</summary>
    public void ShowSyncMenu()
    {
        if (_syncMenu == null || !SyncGroup.IsEffectivelyVisible)
            return;
        _syncMenu.ShowAt(SyncGroup);
        // Keyboard: the first enabled item takes focus so arrows and Enter work at once.
        Dispatcher.UIThread.Post(() =>
        {
            var first = _syncMenu.Items.OfType<MenuItem>().FirstOrDefault(item => item.IsEffectivelyEnabled && item.IsVisible);
            first?.Focus(NavigationMethod.Tab);
        }, DispatcherPriority.Loaded);
    }

    public MenuFlyout? SyncMenu => _syncMenu;

    /// <summary>First focus target for F6.</summary>
    public Control FocusTarget => RepositoryChip;
}
