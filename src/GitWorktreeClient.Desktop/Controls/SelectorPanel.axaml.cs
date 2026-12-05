using System.ComponentModel;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Data.Converters;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using Avalonia.VisualTree;
using GitWorktreeClient.Desktop.Input;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Selectors;

namespace GitWorktreeClient.Desktop.Controls;

/// <summary>
/// Content of a selector flyout: filter field (focused on open; typing filters, arrows move, Enter selects, Escape
/// closes), virtualized two-line rows with row actions on hover and focus, and labeled footer commands.
/// Generic over the item type through <see cref="ISelector"/>.
/// </summary>
public sealed partial class SelectorPanel : UserControl
{
    private ISelector? _selector;

    public SelectorPanel()
    {
        InitializeComponent();
        FilterBox.AddHandler(KeyDownEvent, OnFilterKeyDown, RoutingStrategies.Tunnel);
        Rows.AddHandler(KeyDownEvent, OnRowsKeyDown, RoutingStrategies.Tunnel);
        Rows.AddHandler(TappedEvent, OnRowTapped);
        Rows.SelectionChanged += (_, _) =>
        {
            if (_selector != null && Rows.SelectedItem is SelectorItem item && !ReferenceEquals(_selector.Highlighted, item))
                _selector.Highlighted = item;
        };
        AddHandler(KeyDownEvent, (_, e) =>
        {
            if (e.Key == Key.Escape)
            {
                e.Handled = true;
                CloseRequested?.Invoke();
            }
        }, RoutingStrategies.Tunnel);
    }

    /// <summary>A footer command's label with its access-key marker ("C_lone…"), so Alt+key works inside the flyout.</summary>
    public static readonly IValueConverter AccessTextOf = new FuncValueConverter<AppCommand?, string>(command =>
        command == null ? "" : CommandBinder.Fallback?.AccessText(command) ?? command.Label);

    /// <summary>The panel asks its flyout to close (Escape).</summary>
    public event Action? CloseRequested;

    public ISelector? Selector
    {
        get => _selector;
        set
        {
            if (_selector is INotifyPropertyChanged old)
                old.PropertyChanged -= OnSelectorChanged;
            _selector = value;
            DataContext = value;
            if (_selector is INotifyPropertyChanged next)
                next.PropertyChanged += OnSelectorChanged;
            SyncHighlight();
        }
    }

    public void FocusFilter()
    {
        FilterBox.Focus(NavigationMethod.Tab);
        FilterBox.SelectAll();
    }

    private void OnSelectorChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName is nameof(ISelector.Highlighted) or nameof(ISelector.VisibleItems) or nameof(ISelector.HighlightedIndex))
            SyncHighlight();
    }

    private void SyncHighlight()
    {
        if (_selector == null)
            return;
        var item = _selector.Highlighted;
        if (!ReferenceEquals(Rows.SelectedItem, item))
            Rows.SelectedItem = item;
        if (_selector.HighlightedIndex is var index and >= 0)
            Dispatcher.UIThread.Post(() => Rows.ScrollIntoView(index), DispatcherPriority.Background);
    }

    private void OnFilterKeyDown(object? sender, KeyEventArgs e)
    {
        if (_selector == null)
            return;
        switch (e.Key)
        {
            case Key.Down: _selector.Move(1); break;
            case Key.Up: _selector.Move(-1); break;
            case Key.PageDown: _selector.Move(8); break;
            case Key.PageUp: _selector.Move(-8); break;
            case Key.Enter: _ = _selector.AcceptAsync(null); break;
            default: return;
        }
        e.Handled = true;
    }

    private void OnRowsKeyDown(object? sender, KeyEventArgs e)
    {
        if (_selector == null || e.Source is Button)
            return;
        if (e.Key == Key.Enter)
        {
            e.Handled = true;
            _ = _selector.AcceptAsync(Rows.SelectedItem as SelectorItem);
        }
    }

    private void OnRowTapped(object? sender, TappedEventArgs e)
    {
        if (_selector == null || e.Source is not Visual source || source.FindAncestorOfType<Button>(includeSelf: true) != null)
            return;
        if (source.FindAncestorOfType<ListBoxItem>(includeSelf: true)?.DataContext is SelectorItem item)
            _ = _selector.AcceptAsync(item);
    }
}

/// <summary>
/// Attaches a selector flyout to a title chip: opens under the chip with left edges aligned, 320–480 px wide (at least
/// the chip's width), up to 420 px high; focus goes to the filter field and returns to the chip on close.
/// </summary>
public sealed class SelectorFlyout
{
    private readonly Button _chip;
    private readonly ISelector _selector;
    private readonly Flyout _flyout;
    private readonly SelectorPanel _panel;

    public SelectorFlyout(Button chip, ISelector selector)
    {
        _chip = chip;
        _selector = selector;
        _panel = new SelectorPanel { Selector = selector };
        _flyout = new Flyout
        {
            Content = _panel,
            Placement = PlacementMode.BottomEdgeAlignedLeft,
            VerticalOffset = 4,
            ShowMode = FlyoutShowMode.Standard,
            FlyoutPresenterClasses = { "selector" }
        };
        _flyout.Opened += (_, _) =>
        {
            _chip.Classes.Set("open", true);
            _selector.Opened();
            Dispatcher.UIThread.Post(_panel.FocusFilter, DispatcherPriority.Loaded);
        };
        _flyout.Closed += (_, _) =>
        {
            _chip.Classes.Set("open", false);
            _selector.Closed();
            if (_chip.IsEffectivelyVisible && _chip.IsEffectivelyEnabled)
                _chip.Focus(NavigationMethod.Tab);
        };
        _panel.CloseRequested += Hide;
        selector.CloseRequested += Hide;
        chip.Click += (_, _) => Toggle();
    }

    public bool IsOpen => _flyout.IsOpen;

    /// <summary>The flyout's content (checks and renders).</summary>
    public SelectorPanel Panel => _panel;

    public void Toggle()
    {
        if (_flyout.IsOpen)
            Hide();
        else
            Show();
    }

    public void Show()
    {
        if (!_chip.IsEffectivelyEnabled || !_chip.IsEffectivelyVisible)
            return;
        _panel.Width = Math.Clamp(_chip.Bounds.Width, 360, 480);
        _flyout.ShowAt(_chip);
    }

    public void Hide() => _flyout.Hide();
}
