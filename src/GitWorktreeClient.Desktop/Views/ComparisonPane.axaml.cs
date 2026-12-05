using System.ComponentModel;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using GitWorktreeClient.Desktop.Controls;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>
/// Comparison header and the custom-drawn diff, bound to one view's <see cref="ComparisonWorkflow"/>. The centered
/// message (no selection, loading after 150 ms, no changes, error with Try again) comes from the workflow's state.
/// Owner: history feature (toolbar and overflow commands).
/// </summary>
public sealed partial class ComparisonPane : UserControl
{
    private ComparisonWorkflow? _workflow;

    public ComparisonPane()
    {
        InitializeComponent();
        Get<RadioButton>("UnifiedLayout").IsCheckedChanged += (_, _) => ApplyLayout();
        Get<RadioButton>("SplitLayout").IsCheckedChanged += (_, _) => ApplyLayout();
        Get<RadioButton>("StackedLayout").IsCheckedChanged += (_, _) => ApplyLayout();
        Get<ToggleButton>("IgnoreWhitespace").IsCheckedChanged += OnOptionChanged;
        Get<ToggleButton>("FullContext").IsCheckedChanged += OnOptionChanged;
        Diff.ViewportChanged += UpdatePosition;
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

    public (int Current, int Total) Position => Diff.ChangePosition();

    public void PreviousChangeInDiff() => Diff.PreviousChange();

    public void NextChangeInDiff() => Diff.NextChange();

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
        if (request == null)
        {
            Get<TextBlock>("FileName").Text = "";
            Get<TextBlock>("FileDirectory").Text = "";
            Get<TextBlock>("Additions").Text = "";
            Get<TextBlock>("Removals").Text = "";
            UpdatePosition();
            return;
        }
        var path = request.Path;
        var slash = path.LastIndexOf('/');
        var name = slash < 0 ? path : path[(slash + 1)..];
        Get<TextBlock>("FileName").Text = request.OldPath is { } old && old != path ? $"{old} → {name}" : name;
        Get<TextBlock>("FileDirectory").Text = slash < 0 ? "" : path[..slash];
        var counted = document != null && (ReferenceEquals(document.Request, request) || document.Request == request);
        // "+10 −2" with a true minus sign; a side with nothing is omitted.
        Get<TextBlock>("Additions").Text = counted && document!.Additions > 0 ? $"+{document.Additions:N0}" : "";
        Get<TextBlock>("Removals").Text = counted && document!.Removals > 0 ? $"−{document.Removals:N0}" : "";
        UpdatePosition();
    }

    private void UpdatePosition()
    {
        var (current, total) = Diff.ChangePosition();
        Get<TextBlock>("ChangePosition").Text = total == 0 ? "" : $"{current} / {total}";
        PositionChanged?.Invoke();
    }

    private void ApplyLayout()
    {
        Diff.LayoutMode = Get<RadioButton>("UnifiedLayout").IsChecked == true ? ComparisonLayout.Unified
            : Get<RadioButton>("StackedLayout").IsChecked == true ? ComparisonLayout.Stacked : ComparisonLayout.Split;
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
