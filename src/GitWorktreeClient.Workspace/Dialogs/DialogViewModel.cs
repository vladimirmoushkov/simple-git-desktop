using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Dialogs;

/// <summary>Which footer button Enter activates when focus is not in a multi-line field.</summary>
public enum DialogDefault { Primary, Cancel }

/// <summary>
/// Base of every in-window dialog. The host shows one at a time over a scrim, moves focus in and traps it, maps Esc to
/// <see cref="Cancel"/> and Enter to the default button, and returns focus to the invoking control when it closes.
/// <see cref="DialogService.ShowAsync"/> completes with true when the dialog was accepted.
/// </summary>
public abstract class DialogViewModel : ObservableObject
{
    private readonly TaskCompletionSource<bool> _completion = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private CancellationTokenSource? _accepting;
    private string _title;
    private string? _subtitle;
    private string _primaryText = "OK";
    private string? _cancelText = "Cancel";
    private string? _secondaryText;
    private bool _isDestructive;
    private bool _isBusy;
    private string? _error;
    private string? _busyText;

    protected DialogViewModel(string title)
    {
        _title = title;
    }

    public string Title { get => _title; set => Set(ref _title, value); }

    /// <summary>One muted line under the title.</summary>
    public string? Subtitle { get => _subtitle; set { if (Set(ref _subtitle, value)) Raise(nameof(HasSubtitle)); } }

    public bool HasSubtitle => !string.IsNullOrEmpty(_subtitle);

    public string PrimaryText { get => _primaryText; set => Set(ref _primaryText, value); }

    /// <summary>Null for a dialog with a single button (Esc still closes it).</summary>
    public string? CancelText { get => _cancelText; set { if (Set(ref _cancelText, value)) Raise(nameof(HasCancel)); } }

    public bool HasCancel => _cancelText != null;

    /// <summary>
    /// A second way to go on, beside the primary action (between Cancel and it); null for none. Choosing it closes the
    /// dialog as accepted with <see cref="ChoseSecondary"/> set. It is never the default.
    /// </summary>
    public string? SecondaryText { get => _secondaryText; set { if (Set(ref _secondaryText, value)) Raise(nameof(HasSecondary)); } }

    public bool HasSecondary => _secondaryText != null;

    /// <summary>The dialog was closed with the secondary action.</summary>
    public bool ChoseSecondary { get; private set; }

    /// <summary>
    /// The primary action destroys something: it is styled as danger, it is never the default (Enter cancels) and
    /// focus starts on Cancel.
    /// </summary>
    public bool IsDestructive
    {
        get => _isDestructive;
        set { if (Set(ref _isDestructive, value)) Raise(nameof(Default)); }
    }

    public DialogDefault Default => _isDestructive && HasCancel ? DialogDefault.Cancel : DialogDefault.Primary;

    /// <summary>Preferred width in device-independent pixels (the mock uses 440).</summary>
    public double Width { get; init; } = 440;

    /// <summary>The primary button is enabled (all fields valid).</summary>
    public virtual bool CanAccept => !_isBusy;

    /// <summary>Validation or accept failure shown in the footer.</summary>
    public string? Error { get => _error; set { if (Set(ref _error, value)) Raise(nameof(HasError)); } }

    public bool HasError => !string.IsNullOrEmpty(_error);

    /// <summary>An asynchronous accept (validation, a Git check) is running; fields and buttons wait.</summary>
    public bool IsBusy
    {
        get => _isBusy;
        private set { if (Set(ref _isBusy, value)) RaiseCanAccept(); }
    }

    public string? BusyText { get => _busyText; protected set => Set(ref _busyText, value); }

    public Task<bool> Completion => _completion.Task;

    /// <summary>Raised synchronously on the thread that closed the dialog (the UI thread).</summary>
    internal event Action<DialogViewModel>? ClosedOnUi;

    public bool IsClosed => _completion.Task.IsCompleted;

    /// <summary>
    /// Validates before closing. Return false to keep the dialog open (set <see cref="Error"/> to say why). The token is
    /// cancelled when the user cancels the dialog meanwhile.
    /// </summary>
    protected virtual Task<bool> OnAcceptingAsync(CancellationToken token) => Task.FromResult(true);

    /// <summary>Called once when the dialog closes, accepted or not.</summary>
    protected virtual void OnClosed(bool accepted) { }

    public async Task AcceptAsync()
    {
        if (IsClosed || _isBusy || !CanAccept)
            return;
        Error = null;
        var accepting = new CancellationTokenSource();
        _accepting = accepting;
        IsBusy = true;
        try
        {
            if (await OnAcceptingAsync(accepting.Token).ConfigureAwait(true) && !accepting.IsCancellationRequested)
                Close(true);
        }
        catch (OperationCanceledException) when (accepting.IsCancellationRequested) { }
        catch (Exception ex) when (Operations.OperationTracker.IsReportable(ex))
        {
            Error = ex.Message;
        }
        finally
        {
            _accepting = null;
            accepting.Dispose();
            if (!IsClosed)
                IsBusy = false;
        }
    }

    public void Accept() => _ = AcceptAsync();

    /// <summary>Closes the dialog with the secondary action (accepted, <see cref="ChoseSecondary"/> set).</summary>
    public void AcceptSecondary()
    {
        if (IsClosed || _isBusy || !HasSecondary)
            return;
        ChoseSecondary = true;
        Close(true);
    }

    public void Cancel()
    {
        try { _accepting?.Cancel(); }
        catch (ObjectDisposedException) { }
        Close(false);
    }

    /// <summary>Runs the default action (Enter).</summary>
    public void ActivateDefault()
    {
        if (Default == DialogDefault.Cancel)
            Cancel();
        else
            Accept();
    }

    private void Close(bool accepted)
    {
        if (!_completion.TrySetResult(accepted))
            return;
        OnClosed(accepted);
        Raise(nameof(IsClosed));
        ClosedOnUi?.Invoke(this);
    }

    protected void RaiseCanAccept() => Raise(nameof(CanAccept));
}
