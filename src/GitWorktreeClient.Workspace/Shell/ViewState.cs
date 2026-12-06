using System.Windows.Input;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Shell;

public enum ViewStateKind { Content, Loading, Empty, Error }

/// <summary>
/// What a list or the comparison shows instead of content: a centered message with at most one action. Loading is
/// shown only after <see cref="OperationTracker.ProgressDelay"/> (150 ms) so short reads do not flash. UI thread.
/// </summary>
public sealed class ViewState : ObservableObject
{
    private readonly IUiDispatcher _ui;
    private readonly TimeProvider _time;
    private ViewStateKind _kind = ViewStateKind.Content;
    private string _message = "";
    private string? _actionLabel;
    private ICommand? _action;
    private bool _loadingElapsed;
    private ITimer? _timer;
    private int _generation;

    public ViewState(IUiDispatcher ui, TimeProvider? time = null)
    {
        _ui = ui;
        _time = time ?? TimeProvider.System;
    }

    public ViewStateKind Kind { get => _kind; private set => Set(ref _kind, value); }
    public string Message { get => _message; private set => Set(ref _message, value); }
    public string? ActionLabel { get => _actionLabel; private set { if (Set(ref _actionLabel, value)) Raise(nameof(HasAction)); } }
    public ICommand? Action { get => _action; private set { if (Set(ref _action, value)) Raise(nameof(HasAction)); } }
    public bool HasAction => _actionLabel != null && _action != null;
    public bool IsError => _kind == ViewStateKind.Error;

    /// <summary>The overlay is shown: an empty or error message, or loading that has lasted 150 ms.</summary>
    public bool IsVisible => _kind is ViewStateKind.Empty or ViewStateKind.Error || _kind == ViewStateKind.Loading && _loadingElapsed;

    public void ShowContent() => Apply(ViewStateKind.Content, "", null, null);

    public void ShowLoading(string message)
    {
        if (_kind == ViewStateKind.Loading)
        {
            Message = message;
            return;
        }
        Apply(ViewStateKind.Loading, message, null, null);
        var generation = _generation;
        _timer = _time.CreateTimer(_ => _ui.Post(() =>
        {
            if (generation != _generation || _kind != ViewStateKind.Loading)
                return;
            _loadingElapsed = true;
            Raise(nameof(IsVisible));
        }), null, OperationTracker.ProgressDelay, Timeout.InfiniteTimeSpan);
    }

    public void ShowEmpty(string message, string? actionLabel = null, ICommand? action = null) =>
        Apply(ViewStateKind.Empty, message, actionLabel, action);

    public void ShowError(string message, string? actionLabel = null, ICommand? action = null) =>
        Apply(ViewStateKind.Error, message, actionLabel, action);

    private void Apply(ViewStateKind kind, string message, string? actionLabel, ICommand? action)
    {
        _generation++;
        _timer?.Dispose();
        _timer = null;
        var wasVisible = IsVisible;
        _loadingElapsed = false;
        Kind = kind;
        Message = message;
        ActionLabel = actionLabel;
        Action = action;
        Raise(nameof(IsError));
        if (wasVisible != IsVisible)
            Raise(nameof(IsVisible));
    }
}

/// <summary>An <see cref="ICommand"/> over a delegate, for one-off actions such as Retry.</summary>
public sealed class RelayCommand(Action execute, Func<bool>? canExecute = null) : ICommand
{
    public event EventHandler? CanExecuteChanged;
    public bool CanExecute(object? parameter) => canExecute?.Invoke() ?? true;
    public void Execute(object? parameter) => execute();
    public void RaiseCanExecuteChanged() => CanExecuteChanged?.Invoke(this, EventArgs.Empty);
}
