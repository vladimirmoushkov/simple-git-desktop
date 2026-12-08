using System.ComponentModel;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using Avalonia.VisualTree;
using SimpleGit.Desktop.Input;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Desktop.Views;

/// <summary>
/// Unstaged and Staged lists over <see cref="ChangesWorkflow"/>, which owns the selection: the lists report what the
/// user selects (extended selection: Ctrl/Shift click, Shift+arrows, Ctrl+A) and show what the workflow selects
/// after a refresh or a write. Selecting in one list clears the other. Space or Enter on a row stages or unstages
/// (the selection when the row is part of it). Owner: changes feature.
/// </summary>
public sealed partial class ChangesView : UserControl
{
    private ChangesWorkflow? _workflow;
    private bool _syncing;
    private bool _refocus;
    private bool _userSplit;
    private Dictionary<FileItem, int>? _unstagedIndex;
    private Dictionary<FileItem, int>? _stagedIndex;

    public ChangesView()
    {
        InitializeComponent();
        UnstagedList.SelectionChanged += (_, e) => OnListSelectionChanged(UnstagedList, ChangeSection.Unstaged, e);
        StagedList.SelectionChanged += (_, e) => OnListSelectionChanged(StagedList, ChangeSection.Staged, e);
        foreach (var list in new[] { UnstagedList, StagedList })
        {
            list.AddHandler(KeyDownEvent, OnListKeyDown, RoutingStrategies.Tunnel);
            // Right-clicking an unselected row selects just that row; on a selected row the selection stays (R32).
            list.AddHandler(PointerPressedEvent, OnListPointerPressed, RoutingStrategies.Tunnel);
        }
        Splitter.DragCompleted += (_, _) => _userSplit = true;
        Sections.SizeChanged += (_, e) =>
        {
            if (Math.Abs(e.PreviousSize.Height - e.NewSize.Height) > 0.5)
                UpdateSections();
        };
    }

    public void Attach(ChangesWorkflow workflow)
    {
        _workflow = workflow;
        DataContext = workflow;
        workflow.PropertyChanged += OnWorkflowChanged;
        if (Resources["FileMenu"] is MenuFlyout menu)
            // "Stage 3 files": the binder sets a menu item's header once; the counts change with the selection.
            menu.Opening += (_, _) =>
            {
                if (CommandBinder.Resolve(this) is not { } commands)
                    return;
                foreach (var item in menu.Items.OfType<MenuItem>())
                    if (CommandBinder.GetCommand(item) is { } id && commands.TryGet(id, out var command))
                        item.Header = commands.AccessText(command);
            };
        SetSource(UnstagedList, workflow.Unstaged);
        SetSource(StagedList, workflow.Staged);
        UpdateSections();
        ApplySelection();
    }

    /// <summary>The list that holds the selected file (focus target for F6).</summary>
    public Control FocusTarget => _workflow?.Selection is { Section: ChangeSection.Staged, IsEmpty: false } && StagedList.IsEffectivelyVisible
        ? StagedList
        : UnstagedList.IsEffectivelyVisible ? UnstagedList : StagedList;

    private void OnWorkflowChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_workflow == null)
            return;
        switch (e.PropertyName)
        {
            case nameof(ChangesWorkflow.Unstaged):
                SetSource(UnstagedList, _workflow.Unstaged);
                UpdateSections();
                break;
            case nameof(ChangesWorkflow.Staged):
                SetSource(StagedList, _workflow.Staged);
                UpdateSections();
                break;
            case nameof(ChangesWorkflow.Selection):
                ApplySelection();
                break;
        }
    }

    // ------------------------------------------------------------------ lists → workflow

    private void SetSource(ListBox list, IReadOnlyList<FileItem> items)
    {
        // Replacing the source clears the list's selection; that is not a user choice. Keyboard focus on a row that
        // disappears goes back to the new selection.
        _refocus |= list.IsKeyboardFocusWithin;
        _syncing = true;
        try { list.ItemsSource = items; }
        finally { _syncing = false; }
        if (ReferenceEquals(list, UnstagedList))
            _unstagedIndex = null;
        else
            _stagedIndex = null;
    }

    private void OnListSelectionChanged(ListBox list, ChangeSection section, SelectionChangedEventArgs e)
    {
        if (_syncing || _workflow == null)
            return;
        var selected = list.Selection.SelectedItems.OfType<FileItem>().ToArray();
        if (selected.Length == 0 && _workflow.Selection.Section != section)
            return;
        // The comparison shows the most recently added file (R32); if only removals happened, keep the primary.
        var primary = e.AddedItems.OfType<FileItem>().LastOrDefault();
        if (primary == null && _workflow.Selected is { } current && selected.Contains(current))
            primary = current;
        if (selected.Length > 0)
            ClearOther(section);
        _workflow.SetSelection(new ChangeSelection(section, selected, primary ?? (list.SelectedItem as FileItem)));
    }

    private void ClearOther(ChangeSection section)
    {
        var other = section == ChangeSection.Staged ? UnstagedList : StagedList;
        if (other.Selection.Count == 0)
            return;
        _syncing = true;
        try { other.Selection.Clear(); }
        finally { _syncing = false; }
    }

    // ------------------------------------------------------------------ workflow → lists

    private void ApplySelection()
    {
        if (_workflow == null)
            return;
        var selection = _workflow.Selection;
        _syncing = true;
        try
        {
            Apply(UnstagedList, selection.Section == ChangeSection.Unstaged ? selection : ChangeSelection.None, ref _unstagedIndex);
            Apply(StagedList, selection.Section == ChangeSection.Staged ? selection : ChangeSelection.None, ref _stagedIndex);
        }
        finally { _syncing = false; }
        if (selection.Primary is { } primary)
        {
            var list = primary.Staged ? StagedList : UnstagedList;
            list.ScrollIntoView(primary);
            if (_refocus)
            {
                _refocus = false;
                Dispatcher.UIThread.Post(() =>
                {
                    if (ReferenceEquals(_workflow?.Selected, primary) && list.ContainerFromItem(primary) is { } row)
                        row.Focus(NavigationMethod.Directional);
                }, DispatcherPriority.Loaded);
            }
        }
    }

    private static void Apply(ListBox list, ChangeSelection selection, ref Dictionary<FileItem, int>? index)
    {
        var model = list.Selection;
        var current = model.SelectedItems.OfType<FileItem>().ToArray();
        if (current.Length == selection.Count && current.All(selection.Contains))
            return;
        if (list.ItemsSource is not IReadOnlyList<FileItem> items)
            return;
        index ??= Index(items);
        model.BeginBatchUpdate();
        try
        {
            model.Clear();
            foreach (var item in selection.Items)
                if (index.TryGetValue(item, out var position))
                    model.Select(position);
            if (selection.Primary != null && index.TryGetValue(selection.Primary, out var anchor))
            {
                model.AnchorIndex = anchor;
            }
        }
        finally { model.EndBatchUpdate(); }
    }

    private static Dictionary<FileItem, int> Index(IReadOnlyList<FileItem> items)
    {
        var map = new Dictionary<FileItem, int>(items.Count, ReferenceEqualityComparer.Instance);
        for (var position = 0; position < items.Count; position++)
            map.TryAdd(items[position], position);
        return map;
    }

    // ------------------------------------------------------------------ keyboard and pointer

    private void OnListKeyDown(object? sender, KeyEventArgs e)
    {
        if (sender is not ListBox list || _workflow == null || e.KeyModifiers != KeyModifiers.None || e.Key is not (Key.Space or Key.Enter))
            return;
        if ((e.Source as Visual)?.FindAncestorOfType<ListBoxItem>(includeSelf: true)?.DataContext is not FileItem item)
            return;
        e.Handled = true;
        if (CommandBinder.Resolve(this) is not { } commands)
            return;
        // A submodule changed only inside (alone, or a selection of only such rows): nothing to stage, and the status row says why.
        if (!item.Staged && !item.CanStage &&
            (!_workflow.Selection.Contains(item) || _workflow.Selection.Items.All(selected => !selected.CanStage)))
        {
            _workflow.ExplainNothingToStage(item);
            return;
        }
        _refocus = true;
        if (_workflow.Selection.Contains(item))
            _ = commands[item.Staged ? ChangesCommands.UnstageSelected : ChangesCommands.StageSelected].ExecuteAsync();
        else
            _ = commands[item.Staged ? ChangesCommands.UnstageFile : ChangesCommands.StageFile].ExecuteAsync(item);
    }

    private void OnListPointerPressed(object? sender, PointerPressedEventArgs e)
    {
        if (sender is not ListBox list || !e.GetCurrentPoint(list).Properties.IsRightButtonPressed)
            return;
        if ((e.Source as Visual)?.FindAncestorOfType<ListBoxItem>(includeSelf: true) is not { DataContext: FileItem item } row)
            return;
        row.Focus(NavigationMethod.Pointer);
        if (_workflow != null && !_workflow.Selection.Contains(item))
        {
            ClearOther(item.Staged ? ChangeSection.Staged : ChangeSection.Unstaged);
            _workflow.SetSelection(ChangeSelection.Single(item));
        }
        // Keep a multi-selection: the list must not collapse it to the clicked row.
        e.Handled = true;
    }

    // ------------------------------------------------------------------ sections and split

    private void UpdateSections()
    {
        if (_workflow == null)
            return;
        var unstaged = _workflow.Unstaged.Count;
        var staged = _workflow.Staged.Count;
        var rows = Sections.RowDefinitions;
        var both = unstaged > 0 && staged > 0;
        Splitter.IsVisible = both;
        if (!both)
        {
            rows[0].Height = unstaged > 0 || staged == 0 ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            rows[2].Height = staged > 0 ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
            rows[0].MinHeight = rows[2].MinHeight = 0;
            return;
        }
        rows[0].MinHeight = 80;
        rows[2].MinHeight = 80;
        if (_userSplit && rows[0].Height.IsStar && rows[2].Height.IsStar && rows[0].Height.Value > 0 && rows[2].Height.Value > 0)
            return;
        // Until the user drags the split: a section that fits takes its natural height and the other the rest (the
        // staged files stay visible when they are few); when neither fits, they share by size (30 % to 70 %).
        var available = Sections.Bounds.Height - Splitter.Bounds.Height;
        const double header = 32, row = 26;
        var unstagedHeight = header + unstaged * row;
        var stagedHeight = header + staged * row;
        double share;
        if (available <= 0)
            share = Math.Clamp(unstaged / (double)(unstaged + staged), 0.3, 0.7);
        else if (unstagedHeight + stagedHeight <= available)
            share = unstagedHeight / available;
        else if (stagedHeight <= available * 0.45)
            share = 1 - stagedHeight / available;
        else if (unstagedHeight <= available * 0.55)
            share = unstagedHeight / available;
        else
            share = Math.Clamp(unstaged / (double)(unstaged + staged), 0.3, 0.7);
        share = Math.Clamp(share, 0.15, 0.85);
        rows[0].Height = new GridLength(share, GridUnitType.Star);
        rows[2].Height = new GridLength(1 - share, GridUnitType.Star);
    }
}
