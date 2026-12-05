using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Header;

/// <summary>
/// One rule for closing the window while Git works (inconsistency 20; R32 refused to close even after "Run in
/// background"):
/// <para>
/// Git work always runs in the background of an interactive window. Closing never abandons a Git write half-way and
/// never traps the user: work that can be cancelled (fetch, the network phase of a pull, clone, reads) is cancelled at
/// once, and the window closes by itself as soon as no Git write is running. Work that must finish (commit, switch,
/// merge, the fast-forward of a pull, push, worktree changes) finishes first, with the status row saying the window
/// closes afterwards; the window stays usable meanwhile.
/// </para>
/// UI thread.
/// </summary>
public sealed class CloseGuard
{
    public const string ClosingSuffix = " · closing when done";

    private readonly OperationTracker _operations;
    private readonly IUiDispatcher _ui;
    private Action? _close;

    public CloseGuard(OperationTracker operations, IUiDispatcher ui)
    {
        _operations = operations;
        _ui = ui;
        _operations.StateChanged += OnStateChanged;
    }

    /// <summary>A close was requested and waits for a running write.</summary>
    public bool IsClosePending => _close != null;

    /// <summary>
    /// The user asked to close. Returns true when the window may close now; otherwise cancels what can be cancelled
    /// and calls <paramref name="close"/> once no write is running.
    /// </summary>
    public bool RequestClose(Action close)
    {
        if (!_operations.IsWriting)
        {
            CancelReads();
            return true;
        }
        _close = close;
        foreach (var operation in _operations.Running.ToArray())
        {
            if (operation.CanCancel)
                operation.RequestCancel();
            else if (operation.Options.Exclusive && !operation.Text.EndsWith(ClosingSuffix, StringComparison.Ordinal))
                operation.Report(operation.Text + ClosingSuffix);
        }
        _operations.ShowNotice("The window closes when the running Git operation finishes.");
        return false;
    }

    private void CancelReads()
    {
        foreach (var operation in _operations.Running.ToArray())
            if (operation.CanCancel)
                operation.RequestCancel();
    }

    private void OnStateChanged()
    {
        if (_close == null || _operations.IsWriting)
            return;
        var close = _close;
        _close = null;
        _ui.Post(close);
    }
}
