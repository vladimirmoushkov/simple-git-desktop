using GitWorktreeClient.Workspace.Platform;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Dialogs;

/// <summary>
/// Shows dialogs one at a time: a dialog requested while another is open waits in a queue. UI thread.
/// The frontend's dialog host renders <see cref="Current"/>.
/// </summary>
public sealed class DialogService : ObservableObject
{
    private readonly Queue<DialogViewModel> _queue = new();
    private readonly Stack<DialogViewModel> _covered = new();
    private DialogViewModel? _current;

    public DialogService(IFilePicker? files = null)
    {
        Files = files;
    }

    public IFilePicker? Files { get; set; }

    public DialogViewModel? Current
    {
        get => _current;
        private set { if (Set(ref _current, value)) Raise(nameof(IsOpen)); }
    }

    public bool IsOpen => _current != null;

    public int Pending => _queue.Count;

    /// <summary>Raised when a dialog opens or closes (commands re-evaluate; the host moves focus).</summary>
    public event Action? Changed;

    /// <summary>Shows the dialog (now, or after the ones before it) and completes with true if it was accepted.</summary>
    public Task<bool> ShowAsync(DialogViewModel dialog)
    {
        if (dialog is FormDialog form)
            form.Files ??= Files;
        if (_current == null)
            Open(dialog);
        else
            _queue.Enqueue(dialog);
        return dialog.Completion;
    }

    /// <summary>
    /// Shows a dialog on top of the open one (a confirmation it asks for, or a sub-dialog such as "Edit identities…"),
    /// instead of queueing it behind. The covered dialog stays open and comes back when this one closes. With no dialog
    /// open it is the same as <see cref="ShowAsync"/>.
    /// </summary>
    public Task<bool> ShowOverAsync(DialogViewModel dialog)
    {
        if (_current == null || _current.IsClosed)
            return ShowAsync(dialog);
        if (dialog is FormDialog form)
            form.Files ??= Files;
        _covered.Push(_current);
        Open(dialog);
        return dialog.Completion;
    }

    /// <summary>A confirmation over the open dialog (see <see cref="ShowOverAsync"/>).</summary>
    public Task<bool> ConfirmOverAsync(string title, string message, string? target, string primaryText, bool destructive = false) =>
        ShowOverAsync(new ConfirmationDialog(title, message, target, primaryText, destructive));

    /// <summary>The dialogs under <see cref="Current"/>, nearest first.</summary>
    public IReadOnlyCollection<DialogViewModel> Covered => _covered;

    /// <summary>Asks for confirmation naming the exact target. Destructive actions are never the default.</summary>
    public Task<bool> ConfirmAsync(string title, string message, string? target, string primaryText, bool destructive = false) =>
        ShowAsync(new ConfirmationDialog(title, message, target, primaryText, destructive));

    public Task ShowMessageAsync(string title, string message, string? details = null, bool isError = false) =>
        ShowAsync(new MessageDialog(title, message, details, isError));

    private void Open(DialogViewModel dialog)
    {
        Current = dialog;
        Changed?.Invoke();
        dialog.ClosedOnUi += Closed;
    }

    private void Closed(DialogViewModel dialog)
    {
        if (!ReferenceEquals(_current, dialog))
            return;
        dialog.ClosedOnUi -= Closed;
        // A dialog shown over another: the covered one returns (unless it was closed meanwhile).
        while (_covered.TryPop(out var covered))
        {
            if (covered.IsClosed)
                continue;
            Current = covered;
            Changed?.Invoke();
            return;
        }
        // Skip dialogs that were cancelled while they waited.
        while (_queue.TryDequeue(out var next))
        {
            if (next.IsClosed)
                continue;
            Open(next);
            return;
        }
        Current = null;
        Changed?.Invoke();
    }
}
