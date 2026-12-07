using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using Avalonia.VisualTree;
using GitWorktreeClient.Desktop.Controls;
using GitWorktreeClient.Desktop.Input;
using GitWorktreeClient.Desktop.Platform;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Shell;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>
/// Title row: repository, worktree and branch chips with their flyouts, the sync button with its commits card and its
/// menu, settings and the window controls. The sync menu opens from the chevron segment, from Down or Alt+Down on the
/// primary segment, and from <see cref="RepositoryCommands.ShowSyncMenu"/>; there is no hold-to-open timing. The commits
/// card opens on hover and keyboard focus of the primary segment (<see cref="SyncCardViewModel"/>). Owner: header feature.
/// </summary>
public sealed partial class TitleBar : UserControl
{
    private SelectorFlyout? _repositories;
    private SelectorFlyout? _worktrees;
    private SelectorFlyout? _branches;
    private MenuFlyout? _syncMenu;
    private Flyout? _syncCard;
    private SyncCardViewModel? _card;
    private TopLevel? _watched;
    private bool _focusHandedBack;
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
        _syncMenu.Opened += (_, _) =>
        {
            SyncMenuButton.Classes.Set("open", true);
            model.SyncCard.MenuOpened();
        };
        _syncMenu.Closed += (_, _) =>
        {
            SyncMenuButton.Classes.Set("open", false);
            model.SyncCard.MenuClosed();
            // Focus goes back to the sync button the menu came from (keyboard users keep their place).
            Dispatcher.UIThread.Post(() =>
            {
                if (TopLevel.GetTopLevel(this)?.FocusManager?.GetFocusedElement() is not MenuItem &&
                    SyncButton.IsEffectivelyVisible && !IsKeyboardFocusWithin)
                {
                    // Focus handed back by the menu is not a visit: the commits card does not open for it.
                    _focusHandedBack = true;
                    try { SyncButton.Focus(NavigationMethod.Tab); }
                    finally { _focusHandedBack = false; }
                }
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
        AttachSyncCard(model.SyncCard);
    }

    /// <summary>
    /// The commits card (<see cref="SyncCardViewModel"/> decides when it opens and closes): a transient flyout under the
    /// sync group, right edges aligned, 440 px wide (narrower only where the window has less room), that never takes focus. This view only forwards the pointer over the primary
    /// segment and the card, keyboard focus on the segment, and what dismisses it: a click on the segment (its verb still
    /// runs), a click anywhere else, Escape, and the window losing activation.
    /// </summary>
    private void AttachSyncCard(SyncCardViewModel card)
    {
        _card = card;
        var content = new SyncCard { DataContext = card };
        SyncCardContent = content;
        _syncCard = new CardFlyout
        {
            Content = content,
            Placement = PlacementMode.BottomEdgeAlignedRight,
            VerticalOffset = 4,
            ShowMode = FlyoutShowMode.Transient,
            FlyoutPresenterClasses = { "sync-card" }
        };
        // Closed by anything else than the model (the target left the tree): the model follows.
        _syncCard.Closed += (_, _) =>
        {
            if (card.IsOpen)
                card.Dismiss();
        };
        card.Opened += open =>
        {
            if (open && SyncGroup.IsEffectivelyVisible)
            {
                content.Width = CardContentWidth();
                _syncCard.ShowAt(SyncGroup);
            }
            else
                _syncCard.Hide();
            WatchWindow(open);
        };
        SyncPrimaryArea.PointerEntered += (_, _) => card.PointerEnteredButton();
        SyncPrimaryArea.PointerExited += (_, _) => card.PointerExitedButton();
        content.PointerEntered += (_, _) => card.PointerEnteredCard();
        content.PointerExited += (_, _) => card.PointerExitedCard();
        SyncButton.GotFocus += (_, e) =>
        {
            if (e.NavigationMethod is NavigationMethod.Tab or NavigationMethod.Directional && !_focusHandedBack)
                card.KeyboardFocusEntered();
        };
        SyncButton.LostFocus += (_, _) => card.KeyboardFocusLeft();
        SyncButton.Click += (_, _) => card.Dismiss();
    }

    /// <summary>The card's width: 440 px, or what the window leaves left of the sync group's right edge (8 px margin).</summary>
    public const double CardWidth = 440;

    private double CardContentWidth()
    {
        // The flyout presenter adds a 1 px border on each side.
        var right = TopLevel.GetTopLevel(this) is { } top ? SyncGroup.TranslatePoint(new Point(SyncGroup.Bounds.Width, 0), top)?.X : null;
        var room = right is { } edge ? edge - 8 : CardWidth;
        return Math.Max(200, Math.Min(CardWidth, room)) - 2;
    }

    /// <summary>While the card is open: Escape and a click outside it dismiss it, and so does the window losing activation.</summary>
    private void WatchWindow(bool open)
    {
        if (_watched != null)
        {
            _watched.RemoveHandler(KeyDownEvent, OnWindowKeyDown);
            _watched.RemoveHandler(PointerPressedEvent, OnWindowPointerPressed);
            if (_watched is Window window)
                window.Deactivated -= OnWindowDeactivated;
            _watched = null;
        }
        if (!open || TopLevel.GetTopLevel(this) is not { } top)
            return;
        _watched = top;
        top.AddHandler(KeyDownEvent, OnWindowKeyDown, RoutingStrategies.Tunnel);
        top.AddHandler(PointerPressedEvent, OnWindowPointerPressed, RoutingStrategies.Tunnel, handledEventsToo: true);
        if (top is Window watched)
            watched.Deactivated += OnWindowDeactivated;
    }

    private void OnWindowKeyDown(object? sender, KeyEventArgs e)
    {
        if (e.Key != Key.Escape || _card is not { IsOpen: true } card)
            return;
        e.Handled = true;
        card.Dismiss();
    }

    private void OnWindowPointerPressed(object? sender, PointerPressedEventArgs e)
    {
        if (_card is not { IsOpen: true } card)
            return;
        // A press on the card itself (where the popup shares the window's overlay layer) does not count.
        if (e.Source is Visual source && SyncCardContent is { } content && (ReferenceEquals(source, content) || source.FindAncestorOfType<SyncCard>() == content))
            return;
        card.Dismiss();
    }

    private void OnWindowDeactivated(object? sender, EventArgs e) => _card?.Dismiss();

    /// <summary>
    /// The selector flyouts' popup (the same surface and shadow) without light dismiss: where popups share the window's
    /// overlay layer, light dismiss lays an input layer over the window, which took the pointer off the sync button as
    /// soon as the card opened. Clicks elsewhere are watched instead (<see cref="OnWindowPointerPressed"/>), and pass through.
    /// </summary>
    private sealed class CardFlyout : Flyout
    {
        protected override void OnOpening(System.ComponentModel.CancelEventArgs args)
        {
            base.OnOpening(args);
            Popup.IsLightDismissEnabled = false;
        }
    }

    /// <summary>The commits card's flyout and content (checks and renders).</summary>
    public Flyout? SyncCardFlyout => _syncCard;

    public SyncCard? SyncCardContent { get; private set; }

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
