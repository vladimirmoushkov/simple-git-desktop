using System.Windows.Input;
using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Commands;

/// <summary>
/// One action with a single definition: name, gesture per OS, enabled state and tooltip. Views bind buttons and menu
/// items to it (it is an <see cref="ICommand"/>); the shell maps its gesture to a key binding. A command without a
/// handler is shown disabled with the tooltip "Not available yet".
/// </summary>
public sealed class AppCommand : ObservableObject, ICommand
{
    public const string NotAvailable = "Not available yet";

    private readonly OsFamily _os;
    private Func<object?, Task>? _execute;
    private Func<object?, bool>? _canExecute;
    private Func<object?, string?>? _disabledReason;
    private string _label;
    private string _description;
    private bool _isEnabled;
    private bool _isVisible = true;

    internal AppCommand(CommandRegistry owner, string id, string label, string description, Gesture? gesture, string? icon,
        OsFamily os)
    {
        Owner = owner;
        Id = id;
        _label = label;
        _description = description;
        Gesture = gesture;
        Icon = icon;
        _os = os;
        GestureText = gesture?.Format(os);
    }

    internal CommandRegistry Owner { get; }

    public string Id { get; }

    /// <summary>Menu and button text ("Fetch", "New worktree…"). No access-key markers.</summary>
    public string Label { get => _label; set { if (Set(ref _label, value)) RaiseTooltip(); } }

    /// <summary>What the command does, for the tooltip and the accessible help text.</summary>
    public string Description { get => _description; set { if (Set(ref _description, value)) RaiseTooltip(); } }

    public Gesture? Gesture { get; }

    /// <summary>Gesture as shown on this OS ("Ctrl+Shift+F", "⇧⌘F"), or null.</summary>
    public string? GestureText { get; }

    /// <summary>Icon resource key (e.g. <c>IconFetch</c>) for menus and buttons.</summary>
    public string? Icon { get; }

    /// <summary>A handler is attached (the feature is implemented).</summary>
    public bool IsImplemented => _execute != null;

    public bool IsEnabled { get => _isEnabled; private set => Set(ref _isEnabled, value); }

    /// <summary>Menus hide items whose command is not visible in the current state.</summary>
    public bool IsVisible { get => _isVisible; set => Set(ref _isVisible, value); }

    /// <summary>
    /// Tooltip: the description with the gesture, or why it is disabled ("Not available yet", "A Git operation is
    /// running").
    /// </summary>
    public string Tooltip
    {
        get
        {
            if (!IsImplemented)
                return NotAvailable;
            if (!_isEnabled && (_disabledReason?.Invoke(null) ?? Owner.BlockedReason(this)) is { Length: > 0 } reason)
                return reason;
            return GestureText is { } gesture ? $"{_description} ({gesture})" : _description;
        }
    }

    public event EventHandler? CanExecuteChanged;

    /// <summary>
    /// Attaches the implementation. <paramref name="canExecute"/> is re-evaluated on <see cref="Refresh"/> (the registry
    /// refreshes every command when the workspace, operation or dialog state changes).
    /// </summary>
    public AppCommand SetHandler(Func<object?, Task> execute, Func<object?, bool>? canExecute = null,
        Func<object?, string?>? disabledReason = null)
    {
        _execute = execute;
        _canExecute = canExecute;
        _disabledReason = disabledReason;
        Raise(nameof(IsImplemented));
        Refresh();
        return this;
    }

    public AppCommand SetHandler(Action<object?> execute, Func<object?, bool>? canExecute = null,
        Func<object?, string?>? disabledReason = null) =>
        SetHandler(parameter => { execute(parameter); return Task.CompletedTask; }, canExecute, disabledReason);

    public bool CanExecute(object? parameter) =>
        _execute != null && (_canExecute?.Invoke(parameter) ?? true) && Owner.Allows(this, parameter);

    public async void Execute(object? parameter) => await ExecuteAsync(parameter).ConfigureAwait(true);

    /// <summary>Runs the handler if the command can execute; failures go to the registry's error sink.</summary>
    public async Task<bool> ExecuteAsync(object? parameter = null)
    {
        if (!CanExecute(parameter))
            return false;
        try
        {
            await _execute!(parameter).ConfigureAwait(true);
            return true;
        }
        catch (Exception ex) when (ex is not OutOfMemoryException)
        {
            Owner.ReportFailure(this, ex);
            return false;
        }
    }

    /// <summary>Re-evaluates the parameterless enabled state and tooltip, and notifies bound controls.</summary>
    public void Refresh()
    {
        IsEnabled = CanExecute(null);
        RaiseTooltip();
        CanExecuteChanged?.Invoke(this, EventArgs.Empty);
    }

    private void RaiseTooltip() => Raise(nameof(Tooltip));

    public override string ToString() => GestureText is { } gesture ? $"{Id} ({gesture})" : Id;
}
