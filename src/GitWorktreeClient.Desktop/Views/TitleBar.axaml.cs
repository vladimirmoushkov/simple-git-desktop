using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Desktop.Controls;
using GitWorktreeClient.Desktop.Input;
using GitWorktreeClient.Desktop.Platform;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Shell;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>
/// Title row: repository, worktree and branch chips with their flyouts, the sync button and its menu, settings and
/// the window controls. Owner: header feature.
/// </summary>
public sealed partial class TitleBar : UserControl
{
    private SelectorFlyout? _repositories;
    private SelectorFlyout? _worktrees;
    private SelectorFlyout? _branches;
    private MenuFlyout? _syncMenu;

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
        _repositories = new SelectorFlyout(RepositoryChip, model.Repositories);
        _worktrees = new SelectorFlyout(WorktreeChip, model.Worktrees);
        _branches = new SelectorFlyout(BranchChip, model.Branches);
        commands[RepositoryCommands.ShowRepositories].SetHandler(_ => _repositories.Show(), _ => model.CanSwitch);
        commands[RepositoryCommands.ShowWorktrees].SetHandler(_ => _worktrees.Show(), _ => model.CanSwitch && model.HasSession);
        commands[RepositoryCommands.ShowBranches].SetHandler(_ => _branches.Show(), _ => model.CanSwitch && model.HasSession);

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
            _syncMenu.Items.Add(item);
        }
        _syncMenu.Opened += (_, _) => SyncMenuButton.Classes.Set("open", true);
        _syncMenu.Closed += (_, _) => SyncMenuButton.Classes.Set("open", false);
        SyncMenuButton.Click += (_, _) => ShowSyncMenu();
        // R32: the Down arrow on the primary sync button opens the menu.
        SyncButton.AddHandler(KeyDownEvent, (_, e) =>
        {
            if (e.Key == Key.Down)
            {
                e.Handled = true;
                ShowSyncMenu();
            }
        }, RoutingStrategies.Tunnel);
    }

    /// <summary>Opens the sync menu under the title, right edges aligned with the whole sync button.</summary>
    public void ShowSyncMenu() => _syncMenu?.ShowAt(SyncGroup);

    public MenuFlyout? SyncMenu => _syncMenu;

    /// <summary>First focus target for F6.</summary>
    public Control FocusTarget => RepositoryChip;
}
