using System.ComponentModel;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Desktop.Controls;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Settings;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>
/// Comparison header and the custom-drawn diff, bound to one view's <see cref="ComparisonWorkflow"/>. The centered
/// message (no selection, loading after 150 ms, binary, too large, no changes, error with one action) comes from the
/// workflow's state. The layout choice is shared by both panes and saved in the settings.
/// Owner: history feature (toolbar, overflow commands, states).
/// </summary>
public sealed partial class ComparisonPane : UserControl
{
    private static readonly List<ComparisonPane> Panes = [];
    private ComparisonWorkflow? _workflow;
    private SettingsStore? _settings;
    private bool _applyingLayout;

    public ComparisonPane()
    {
        InitializeComponent();
        Get<RadioButton>("UnifiedLayout").IsCheckedChanged += (_, _) => OnLayoutPicked();
        Get<RadioButton>("SplitLayout").IsCheckedChanged += (_, _) => OnLayoutPicked();
        Get<RadioButton>("StackedLayout").IsCheckedChanged += (_, _) => OnLayoutPicked();
        Get<ToggleButton>("IgnoreWhitespace").IsCheckedChanged += OnOptionChanged;
        Get<ToggleButton>("FullContext").IsCheckedChanged += OnOptionChanged;
        Diff.ViewportChanged += SchedulePosition;
        Get<MenuItem>("CopyItem").Click += (_, _) => _ = Diff.CopySelectionAsync();
        Get<MenuItem>("SelectAllItem").Click += (_, _) => Diff.SelectAll();
        Diff.SelectionChanged += () => Get<MenuItem>("CopyItem").IsEnabled = Diff.HasSelection;
        Get<MenuItem>("CopyItem").IsEnabled = false;
    }

    /// <summary>Raised when whitespace or context options change, so the owner re-reads the comparison.</summary>
    public event Action? OptionsChanged;

    /// <summary>Raised when the change position or count changes (previous/next commands re-evaluate).</summary>
    public event Action? PositionChanged;

    public ComparisonWorkflow? Workflow => _workflow;

    private T Get<T>(string name) where T : Control => this.FindControl<T>(name)!;

    public void Bind(ComparisonWorkflow workflow)
    {
        _workflow = workflow;
        Message.DataContext = workflow.State;
        workflow.PropertyChanged += OnWorkflowChanged;
        workflow.DocumentUpdated += OnDocumentUpdated;
        Sync();
    }

    protected override void OnAttachedToVisualTree(VisualTreeAttachmentEventArgs e)
    {
        base.OnAttachedToVisualTree(e);
        Panes.Add(this);
        if (TopLevel.GetTopLevel(this) is MainWindow window && _settings == null)
        {
            _settings = window.Shell.Settings;
            // The settings may still be loading at startup: follow them when they arrive (or change elsewhere).
            _settings.Changed += OnSettingsChanged;
            ApplyLayout(ParseLayout(_settings.Current.ComparisonLayout), save: false);
        }
    }

    private void OnSettingsChanged() => Avalonia.Threading.Dispatcher.UIThread.Post(() =>
    {
        if (_settings != null && ParseLayout(_settings.Current.ComparisonLayout) is var layout && layout != Diff.LayoutMode)
            ApplyLayout(layout, save: false);
    });

    protected override void OnDetachedFromVisualTree(VisualTreeAttachmentEventArgs e)
    {
        Panes.Remove(this);
        if (_settings != null)
            _settings.Changed -= OnSettingsChanged;
        _settings = null;
        base.OnDetachedFromVisualTree(e);
    }

    /// <summary>Change position for the previous/next commands: (current block, 1-based or 0 above the first; total).</summary>
    public (int Current, int Total) Position => Diff.ChangePosition();

    public void PreviousChangeInDiff() => Diff.PreviousChange();

    public void NextChangeInDiff() => Diff.NextChange();

    public ComparisonLayout Layout => Diff.LayoutMode;

    private void OnWorkflowChanged(object? sender, PropertyChangedEventArgs e) => Sync();

    private void OnDocumentUpdated(ComparisonDocument document)
    {
        Diff.Refresh();
        UpdateHeader();
    }

    private void Sync()
    {
        if (_workflow == null)
            return;
        if (!ReferenceEquals(Diff.Document, _workflow.Document))
            Diff.Document = _workflow.Document;
        UpdateHeader();
    }

    private void UpdateHeader()
    {
        var request = _workflow?.Request;
        var document = _workflow?.Document;
        var nameText = Get<TextBlock>("FileName");
        var directoryText = Get<TextBlock>("FileDirectory");
        if (request == null)
        {
            nameText.Text = "";
            directoryText.Text = "";
            Get<TextBlock>("Additions").Text = "";
            Get<TextBlock>("Removals").Text = "";
            Get<Border>("StateTag").IsVisible = false;
            ToolTip.SetTip(nameText, null);
            UpdatePosition();
            return;
        }
        var path = request.Path;
        var (name, directory) = Split(path);
        if (request.OldPath is { } old && old != path)
        {
            // Renames read "old → new"; the old directory shows only when it differs.
            var (oldName, oldDirectory) = Split(old);
            nameText.Text = oldDirectory == directory ? $"{oldName} → {name}" : $"{old} → {name}";
        }
        else
            nameText.Text = name;
        directoryText.Text = directory;
        ToolTip.SetTip(nameText, request.OldPath is { } renamed && renamed != path ? $"{renamed} → {path}" : path);
        var counted = document != null && document.Request == request && document.Status != ComparisonStatus.TooLarge;
        // "+10 −2" with a true minus sign; a side with nothing is omitted.
        Get<TextBlock>("Additions").Text = counted && document!.Additions > 0 ? $"+{document.Additions:N0}" : "";
        Get<TextBlock>("Removals").Text = counted && document!.Removals > 0 ? $"−{document.Removals:N0}" : "";
        // A conflicted file names its unmerged state ("Conflict · both modified") whatever the comparison shows.
        var state = _workflow?.Conflict?.Label ?? (counted ? StateOf(document!) : null);
        Get<Border>("StateTag").IsVisible = state != null;
        Get<TextBlock>("StateText").Text = state ?? "";
        UpdatePosition();
    }

    /// <summary>The file's state chip: added, deleted, renamed (with similarity), mode change.</summary>
    private static string? StateOf(ComparisonDocument document)
    {
        var header = document.Header;
        if (header.IsSubmodule)
            return "Submodule";
        if (header.IsNew)
            return "Added";
        if (header.IsDeleted)
            return "Deleted";
        var parts = new List<string>(2);
        if (header.IsRename)
            parts.Add(header.Similarity is { } similarity && similarity < 100 ? $"Renamed · {similarity}% similar" : "Renamed");
        if (header.ModeChanged)
            parts.Add($"Mode {header.OldMode} → {header.NewMode}");
        return parts.Count > 0 ? string.Join(" · ", parts) : null;
    }

    private static (string Name, string Directory) Split(string path)
    {
        var slash = path.LastIndexOf('/');
        return slash < 0 ? (path, "") : (path[(slash + 1)..], path[..slash]);
    }

    private bool _positionScheduled;

    /// <summary>
    /// Scrolling moves the viewport once per input event, several times per frame with a fast wheel or a drag: the
    /// readout (and the previous/next commands it refreshes) follows at most once per frame, at the start of the frame
    /// that draws the new viewport.
    /// </summary>
    private void SchedulePosition()
    {
        if (_positionScheduled)
            return;
        if (TopLevel.GetTopLevel(this) is not { } top)
        {
            UpdatePosition();
            return;
        }
        _positionScheduled = true;
        top.RequestAnimationFrame(_ =>
        {
            _positionScheduled = false;
            UpdatePosition();
        });
    }

    private void UpdatePosition()
    {
        var (current, total) = Diff.ChangePosition();
        Get<TextBlock>("ChangePosition").Text = total == 0 ? "" : current == 0 ? $"– / {total:N0}" : $"{current:N0} / {total:N0}";
        PositionChanged?.Invoke();
    }

    private static ComparisonLayout ParseLayout(string? text) =>
        Enum.TryParse<ComparisonLayout>(text, ignoreCase: true, out var layout) ? layout : ComparisonLayout.Split;

    private void OnLayoutPicked()
    {
        if (_applyingLayout)
            return;
        var layout = Get<RadioButton>("UnifiedLayout").IsChecked == true ? ComparisonLayout.Unified
            : Get<RadioButton>("StackedLayout").IsChecked == true ? ComparisonLayout.Stacked : ComparisonLayout.Split;
        if (layout == Diff.LayoutMode)
            return;
        // One choice for both panes, remembered across sessions.
        var window = TopLevel.GetTopLevel(this);
        foreach (var pane in Panes.ToArray())
            if (ReferenceEquals(TopLevel.GetTopLevel(pane), window))
                pane.ApplyLayout(layout, save: false);
        _settings?.Update(settings => settings.ComparisonLayout = layout.ToString());
    }

    private void ApplyLayout(ComparisonLayout layout, bool save)
    {
        _applyingLayout = true;
        try
        {
            Get<RadioButton>("UnifiedLayout").IsChecked = layout == ComparisonLayout.Unified;
            Get<RadioButton>("SplitLayout").IsChecked = layout == ComparisonLayout.Split;
            Get<RadioButton>("StackedLayout").IsChecked = layout == ComparisonLayout.Stacked;
        }
        finally { _applyingLayout = false; }
        Diff.LayoutMode = layout;
        if (save)
            _settings?.Update(settings => settings.ComparisonLayout = layout.ToString());
        UpdatePosition();
    }

    private void OnOptionChanged(object? sender, RoutedEventArgs e)
    {
        if (_workflow == null)
            return;
        _workflow.IgnoreWhitespace = Get<ToggleButton>("IgnoreWhitespace").IsChecked == true;
        _workflow.FullContext = Get<ToggleButton>("FullContext").IsChecked == true;
        OptionsChanged?.Invoke();
    }
}
