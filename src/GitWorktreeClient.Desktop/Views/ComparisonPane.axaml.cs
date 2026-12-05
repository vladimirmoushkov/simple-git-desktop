using System.ComponentModel;
using System.Diagnostics;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Interactivity;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using GitWorktreeClient.Desktop.Controls;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Desktop.Views;

/// <summary>Comparison header and the custom-drawn diff, bound to one view's <see cref="ComparisonWorkflow"/>.</summary>
public sealed partial class ComparisonPane : UserControl
{
    private static readonly TimeSpan ProgressDelay = TimeSpan.FromMilliseconds(150);
    private readonly DispatcherTimer _progress;
    private ComparisonWorkflow? _workflow;

    public ComparisonPane()
    {
        InitializeComponent();
        _progress = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(30) };
        _progress.Tick += (_, _) => UpdateMessage();
        Get<RadioButton>("UnifiedLayout").IsCheckedChanged += (_, _) => ApplyLayout();
        Get<RadioButton>("SplitLayout").IsCheckedChanged += (_, _) => ApplyLayout();
        Get<RadioButton>("StackedLayout").IsCheckedChanged += (_, _) => ApplyLayout();
        Get<ToggleButton>("IgnoreWhitespace").IsCheckedChanged += OnOptionChanged;
        Get<ToggleButton>("FullContext").IsCheckedChanged += OnOptionChanged;
        Get<Button>("PreviousChange").Click += (_, _) => Diff.PreviousChange();
        Get<Button>("NextChange").Click += (_, _) => Diff.NextChange();
        Diff.ViewportChanged += UpdatePosition;
    }


    /// <summary>Raised when whitespace or context options change, so the owner re-reads the comparison.</summary>
    public event Action? OptionsChanged;

    private T Get<T>(string name) where T : Control => this.FindControl<T>(name)!;

    public void Bind(ComparisonWorkflow workflow)
    {
        _workflow = workflow;
        workflow.PropertyChanged += OnWorkflowChanged;
        workflow.DocumentUpdated += OnDocumentUpdated;
        Sync();
    }

    private void OnWorkflowChanged(object? sender, PropertyChangedEventArgs e) => Sync();

    private void OnDocumentUpdated(ComparisonDocument document)
    {
        Diff.Refresh();
        UpdateHeader();
        UpdateMessage();
    }

    private void Sync()
    {
        if (_workflow == null)
            return;
        if (!ReferenceEquals(Diff.Document, _workflow.Document))
            Diff.Document = _workflow.Document;
        UpdateHeader();
        UpdateMessage();
        if (_workflow.IsLoading)
            _progress.Start();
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
            Get<TextBlock>("ChangePosition").Text = "";
            return;
        }
        var path = request.Path;
        var slash = path.LastIndexOf('/');
        var name = slash < 0 ? path : path[(slash + 1)..];
        Get<TextBlock>("FileName").Text = request.OldPath is { } old && old != path ? $"{old} → {name}" : name;
        Get<TextBlock>("FileDirectory").Text = slash < 0 ? "" : path[..slash];
        var counted = document != null && ReferenceEquals(document.Request, request) || document?.Request == request;
        Get<TextBlock>("Additions").Text = counted && document!.Additions + document.Removals > 0 ? $"+{document.Additions:N0}" : "";
        Get<TextBlock>("Removals").Text = counted && document!.Additions + document.Removals > 0 ? $"−{document.Removals:N0}" : "";
        UpdatePosition();
    }

    private void UpdatePosition()
    {
        var (current, total) = Diff.ChangePosition();
        Get<TextBlock>("ChangePosition").Text = total == 0 ? "" : $"{current} / {total}";
        Get<Button>("PreviousChange").IsEnabled = total > 0 && current > 1;
        Get<Button>("NextChange").IsEnabled = total > 0 && current < total;
    }

    /// <summary>Centered message: placeholder, "Reading changes…" only after 150 ms, or no-changes text.</summary>
    private void UpdateMessage()
    {
        if (_workflow == null)
            return;
        var document = _workflow.Document;
        string message;
        if (_workflow.IsLoading)
        {
            var waited = Stopwatch.GetElapsedTime(_workflow.LoadStarted);
            message = waited >= ProgressDelay ? "Reading changes…" : "";
            if (waited < ProgressDelay || document == null || document.Before.Count == 0)
            {
                if (!_progress.IsEnabled)
                    _progress.Start();
            }
        }
        else
        {
            _progress.Stop();
            message = document switch
            {
                null => _workflow.Placeholder,
                { Status: ComparisonStatus.Failed } failed => failed.Error is { } error ? $"Unable to load this comparison. {error.Split('\n')[0]}" : "Unable to load this comparison",
                { Message: { } note } => note,
                { Before.Count: 0 } => document.Request.IgnoreWhitespace ? "No changes with whitespace ignored" : "No textual changes",
                _ => ""
            };
        }
        if (Diff.Message != message)
            Diff.Message = message;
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
