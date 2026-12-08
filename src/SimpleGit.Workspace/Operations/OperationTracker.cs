using SimpleGit.Core;
using SimpleGit.Workspace.Threading;

namespace SimpleGit.Workspace.Operations;

/// <summary>How an operation behaves in the status row and against other operations.</summary>
public sealed record OperationOptions
{
    /// <summary>A Cancel button is offered (until <see cref="Operation.EnterFinishing"/>).</summary>
    public bool CanCancel { get; init; } = true;

    /// <summary>
    /// A write (fetch, commit, stage, switch…): only one runs at a time, and commands that would conflict are disabled
    /// while it runs (<see cref="OperationTracker.IsWriting"/>).
    /// </summary>
    public bool Exclusive { get; init; }

    /// <summary>
    /// Automatic work the user did not start (a refresh, a history page): it does not clear an error that is shown,
    /// and while an error is shown the status row keeps the error instead of this operation's text.
    /// </summary>
    public bool Background { get; init; }

    public static OperationOptions Read { get; } = new();
    public static OperationOptions BackgroundRead { get; } = new() { Background = true };
    public static OperationOptions Write { get; } = new() { Exclusive = true };
    public static OperationOptions UncancellableWrite { get; } = new() { Exclusive = true, CanCancel = false };
}

/// <summary>
/// A quiet text button after a notice in the status row ("Undo", "Speed up"). Running it clears the notice first. At most
/// two per notice.
/// </summary>
/// <param name="Label">The button's text, also its accessible name.</param>
/// <param name="Run">What it does (UI thread).</param>
/// <param name="Tooltip">What it does, in a sentence (the tooltip); null for none.</param>
public sealed record NoticeAction(string Label, Action Run, string? Tooltip = null);

/// <summary>An error shown in the status row until dismissed or until the user starts another operation.</summary>
/// <param name="Summary">The headline, shown in the status row and as the Details dialog's headline.</param>
/// <param name="Details">Full text for the Details dialog.</param>
/// <param name="Operation">The operation text it came from, if any (the Details dialog title).</param>
public sealed record OperationError(string Summary, string Details, string? Operation)
{
    public static OperationError From(Exception exception, string? operation = null) => FromText(exception.Message, operation);

    public static OperationError FromText(string text, string? operation = null)
    {
        text = text.Trim();
        var summary = Headline(text);
        return new OperationError(summary.Length > 0 ? summary : "The operation failed.", text, operation);
    }

    /// <summary>
    /// The line that says what went wrong. Git prints informational lines first ("Preparing worktree (new branch …)",
    /// "Cloning into …") and the error after them, so the headline is the first <c>fatal:</c> line, else the first
    /// <c>error:</c> line, else the first line. Only the first paragraph counts: where the app explains a failure itself
    /// it writes the explanation first and Git's output after a blank line. The full text stays in the details.
    /// </summary>
    public static string Headline(string text)
    {
        text = text.Trim().ReplaceLineEndings("\n");
        var paragraph = text.IndexOf("\n\n", StringComparison.Ordinal) is var end and >= 0 ? text[..end] : text;
        var lines = paragraph.Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        return lines.FirstOrDefault(line => line.StartsWith("fatal:", StringComparison.Ordinal))
               ?? lines.FirstOrDefault(line => line.StartsWith("error:", StringComparison.Ordinal))
               ?? (lines.Length > 0 ? lines[0] : "");
    }
}

public enum OperationState { Running, Cancelling, Finishing, Completed, Failed, Cancelled }

/// <summary>
/// A running operation. The owner reports text and progress (from any thread), may enter a phase that must finish
/// (no Cancel), and ends it with <see cref="Complete"/>, <see cref="Fail(Exception)"/> or by cancellation.
/// </summary>
public sealed class Operation : ObservableObject
{
    private readonly OperationTracker _tracker;
    private readonly CancellationTokenSource _cancellation;
    private string _text;
    private double? _progress;
    private OperationState _state = OperationState.Running;
    private int _reportPosted;
    private (string? Text, double? Progress, bool HasProgress) _pendingReport;

    internal Operation(OperationTracker tracker, string text, OperationOptions options, CancellationToken linked)
    {
        _tracker = tracker;
        _text = text;
        Options = options;
        _cancellation = linked.CanBeCanceled ? CancellationTokenSource.CreateLinkedTokenSource(linked) : new CancellationTokenSource();
        Token = _cancellation.Token;
        Started = tracker.Time.GetTimestamp();
    }

    public OperationOptions Options { get; }
    public long Started { get; }
    public CancellationToken Token { get; }

    public string Text { get => _text; private set => Set(ref _text, value); }

    /// <summary>Determinate progress from 0 to 1 when Git reports it; null for indeterminate.</summary>
    public double? Progress { get => _progress; private set { if (Set(ref _progress, value)) Raise(nameof(ProgressPercent)); } }

    public string ProgressPercent => _progress is { } value ? $"{Math.Round(value * 100):0}%" : "";

    public OperationState State
    {
        get => _state;
        private set
        {
            if (Set(ref _state, value))
            {
                Raise(nameof(CanCancel));
                Raise(nameof(IsRunning));
            }
        }
    }

    public bool IsRunning => _state is OperationState.Running or OperationState.Cancelling or OperationState.Finishing;

    /// <summary>Cancel is offered right now (not while finishing, not after Cancel was pressed).</summary>
    public bool CanCancel => Options.CanCancel && _state == OperationState.Running;

    /// <summary>Updates text and/or progress. Safe from any thread; reports from workers are coalesced per frame.</summary>
    public void Report(string? text = null, double? progress = null) => Report(text, progress, hasProgress: progress != null);

    /// <summary>Clears determinate progress (back to indeterminate).</summary>
    public void ClearProgress() => Report(null, null, hasProgress: true);

    private void Report(string? text, double? progress, bool hasProgress)
    {
        if (_tracker.Ui.CheckAccess())
        {
            Apply(text, progress, hasProgress);
            return;
        }
        lock (_cancellation)
        {
            _pendingReport = (text ?? _pendingReport.Text, hasProgress ? progress : _pendingReport.Progress,
                hasProgress || _pendingReport.HasProgress);
        }
        if (Interlocked.Exchange(ref _reportPosted, 1) != 0)
            return;
        _tracker.Ui.Post(() =>
        {
            (string? Text, double? Progress, bool HasProgress) report;
            lock (_cancellation)
            {
                report = _pendingReport;
                _pendingReport = default;
                Volatile.Write(ref _reportPosted, 0);
            }
            Apply(report.Text, report.Progress, report.HasProgress);
        });
    }

    private void Apply(string? text, double? progress, bool hasProgress)
    {
        if (!IsRunning)
            return;
        if (text != null && _state != OperationState.Cancelling)
            Text = text;
        if (hasProgress)
            Progress = progress is { } value ? Math.Clamp(value, 0, 1) : null;
    }

    /// <summary>
    /// The operation reached a phase that must finish (for example "Finishing commit…"): Cancel is withdrawn.
    /// </summary>
    public void EnterFinishing(string? text = null) => _tracker.OnUi(() =>
    {
        if (_state != OperationState.Running && _state != OperationState.Cancelling)
            return;
        State = OperationState.Finishing;
        if (text != null)
            Text = text;
    });

    /// <summary>
    /// Ends the operation successfully; <paramref name="notice"/> replaces the idle text until the next one, with
    /// <paramref name="actions"/> after it (at most two).
    /// </summary>
    public void Complete(string? notice = null, IReadOnlyList<NoticeAction>? actions = null) => _tracker.OnUi(() =>
    {
        // Cancel was pressed but the work finished anyway: report what happened, not "Cancelled".
        _tracker.Finish(this, OperationState.Completed, notice, null, actions);
    });

    /// <summary>Ends the operation with an error that stays in the status row.</summary>
    public void Fail(Exception exception) => Fail(OperationError.From(exception, _text));

    public void Fail(OperationError error) => _tracker.OnUi(() => _tracker.Finish(this, OperationState.Failed, null, error, null));

    /// <summary>Ends the operation as cancelled (the status row reads "Cancelled").</summary>
    public void Cancelled() => _tracker.OnUi(() => _tracker.Finish(this, OperationState.Cancelled, "Cancelled", null, null));

    /// <summary>Requests cancellation. Acknowledged at once (text "Cancelling…", no Cancel button).</summary>
    internal bool RequestCancel()
    {
        if (!CanCancel)
            return false;
        State = OperationState.Cancelling;
        Text = "Cancelling…";
        try { _cancellation.Cancel(); }
        catch (ObjectDisposedException) { }
        catch (AggregateException) { }
        return true;
    }

    internal void MarkEnded(OperationState state)
    {
        State = state;
        _cancellation.Dispose();
    }
}

/// <summary>
/// One place that owns what is running: the status row shows <see cref="Current"/> (after 150 ms), the error that
/// stays until dismissed, and Cancel. Writes are exclusive; <see cref="IsWriting"/> disables conflicting commands.
/// All members are for the UI thread except <see cref="Operation.Report(string?, double?)"/>.
/// </summary>
public sealed class OperationTracker : ObservableObject
{
    /// <summary>Progress becomes visible only after this delay so short reads do not flash.</summary>
    public static readonly TimeSpan ProgressDelay = TimeSpan.FromMilliseconds(150);

    private readonly List<Operation> _running = [];
    private ITimer? _revealTimer;
    private Operation? _current;
    private OperationError? _error;
    private string? _notice;
    private IReadOnlyList<NoticeAction> _noticeActions = [];
    private bool _isProgressVisible;

    public OperationTracker(IUiDispatcher ui, TimeProvider? time = null)
    {
        Ui = ui;
        Time = time ?? TimeProvider.System;
    }

    internal IUiDispatcher Ui { get; }
    internal TimeProvider Time { get; }

    /// <summary>
    /// The operation the status row describes and Cancel acts on: a running write; else the newest operation the user
    /// started; else the newest automatic one. A refresh or a read that starts during a fetch does not take the row
    /// from the fetch, so Cancel always cancels what the row names.
    /// </summary>
    public Operation? Current { get => _current; private set => Set(ref _current, value); }

    private Operation? Foremost()
    {
        Operation? best = null;
        foreach (var operation in _running)
            if (best == null || Rank(operation) >= Rank(best))
                best = operation;
        return best;

        static int Rank(Operation operation) => operation.Options.Exclusive ? 2 : operation.Options.Background ? 0 : 1;
    }

    public IReadOnlyList<Operation> Running => _running;

    public bool IsBusy => _running.Count > 0;

    /// <summary>An exclusive operation (a write) is running.</summary>
    public bool IsWriting => _running.Exists(operation => operation.Options.Exclusive);

    /// <summary>The current operation has run for at least <see cref="ProgressDelay"/>.</summary>
    public bool IsProgressVisible { get => _isProgressVisible; private set => Set(ref _isProgressVisible, value); }

    public OperationError? Error { get => _error; private set { if (Set(ref _error, value)) Raise(nameof(HasError)); } }

    public bool HasError => _error != null;

    /// <summary>Muted text that replaces the idle text after an operation ("Cancelled", "Settings saved").</summary>
    public string? Notice { get => _notice; private set => Set(ref _notice, value); }

    /// <summary>The quiet buttons after <see cref="Notice"/> (empty for most notices); they go with it.</summary>
    public IReadOnlyList<NoticeAction> NoticeActions { get => _noticeActions; private set => Set(ref _noticeActions, value); }

    /// <summary>Raised whenever busy, writing or error state changes (command enable state follows it).</summary>
    public event Action? StateChanged;

    /// <summary>
    /// Starts an operation. A user-started operation clears the shown error and notice. Starting a write while
    /// another write runs throws; check <see cref="IsWriting"/> (commands do) first.
    /// </summary>
    public Operation Start(string text, OperationOptions? options = null, CancellationToken cancellation = default)
    {
        options ??= OperationOptions.Read;
        if (options.Exclusive && IsWriting)
            throw new InvalidOperationException("Another Git operation is running.");
        var operation = new Operation(this, text, options, cancellation);
        if (!options.Background)
        {
            Error = null;
            SetNotice(null, null);
        }
        _running.Add(operation);
        if (ReferenceEquals(Foremost(), operation))
        {
            Current = operation;
            IsProgressVisible = false;
            ScheduleReveal(operation);
        }
        RaiseState();
        return operation;
    }

    /// <summary>Runs <paramref name="work"/> as an operation: completes it, reports a failure or a cancellation.</summary>
    public async Task<bool> RunAsync(string text, Func<Operation, Task> work, OperationOptions? options = null,
        string? completedNotice = null)
    {
        var operation = Start(text, options);
        try
        {
            await work(operation).ConfigureAwait(true);
            operation.Complete(completedNotice);
            return true;
        }
        catch (OperationCanceledException) when (operation.Token.IsCancellationRequested)
        {
            operation.Cancelled();
        }
        catch (Exception ex) when (IsReportable(ex))
        {
            operation.Fail(ex);
        }
        return false;
    }

    /// <summary>Exceptions that are user-facing failures rather than bugs.</summary>
    public static bool IsReportable(Exception exception) => exception is GitException or IOException
        or UnauthorizedAccessException or ArgumentException or InvalidOperationException
        or Platform.ShellLaunchException or System.ComponentModel.Win32Exception or TimeoutException;

    /// <summary>Cancels the current operation if it offers Cancel. Acknowledged synchronously.</summary>
    public bool Cancel()
    {
        var operation = _current;
        if (operation == null || !operation.RequestCancel())
            return false;
        RaiseState();
        return true;
    }

    public void DismissError() => Error = null;

    /// <summary>Reports an error that did not come from a tracked operation (a launch, a clipboard write).</summary>
    public void ReportError(OperationError error) => OnUi(() => Error = error);

    public void ReportError(Exception exception, string? operation = null) => ReportError(OperationError.From(exception, operation));

    public void ShowNotice(string? notice) => ShowNotice(notice, null);

    /// <summary>Shows <paramref name="notice"/> with up to two quiet buttons after it (<see cref="NoticeAction"/>).</summary>
    public void ShowNotice(string? notice, IReadOnlyList<NoticeAction>? actions) => OnUi(() =>
    {
        SetNotice(notice, actions);
        RaiseState();
    });

    /// <summary>A notice button was pressed: the notice goes, then the action runs. Ignored once the notice was replaced.</summary>
    public void RunNoticeAction(NoticeAction action)
    {
        if (!_noticeActions.Contains(action))
            return;
        SetNotice(null, null);
        RaiseState();
        action.Run();
    }

    private void SetNotice(string? notice, IReadOnlyList<NoticeAction>? actions)
    {
        if (actions is { Count: > 2 })
            throw new ArgumentException("A notice has at most two buttons.", nameof(actions));
        // The buttons first: the view shows them only while the notice is shown.
        NoticeActions = notice == null || actions == null ? [] : actions;
        Notice = notice;
    }

    internal void Finish(Operation operation, OperationState state, string? notice, OperationError? error,
        IReadOnlyList<NoticeAction>? actions)
    {
        if (!_running.Remove(operation))
            return;
        operation.MarkEnded(state);
        if (error != null)
            Error = error;
        else if (notice != null && !operation.Options.Background)
            SetNotice(notice, actions);
        if (ReferenceEquals(_current, operation))
        {
            var next = Foremost();
            Current = next;
            if (next == null)
            {
                _revealTimer?.Dispose();
                _revealTimer = null;
                IsProgressVisible = false;
            }
            else
            {
                // The operation underneath keeps its own clock: visible at once if it has already run 150 ms.
                IsProgressVisible = Time.GetElapsedTime(next.Started) >= ProgressDelay;
                if (!IsProgressVisible)
                    ScheduleReveal(next);
            }
        }
        RaiseState();
    }

    private void ScheduleReveal(Operation operation)
    {
        _revealTimer?.Dispose();
        var remaining = ProgressDelay - Time.GetElapsedTime(operation.Started);
        if (remaining <= TimeSpan.Zero)
        {
            IsProgressVisible = true;
            return;
        }
        _revealTimer = Time.CreateTimer(_ => Ui.Post(() =>
        {
            if (ReferenceEquals(_current, operation) && operation.IsRunning)
                IsProgressVisible = true;
        }), null, remaining, Timeout.InfiniteTimeSpan);
    }

    internal void OnUi(Action action)
    {
        if (Ui.CheckAccess())
            action();
        else
            Ui.Post(action);
    }

    private void RaiseState()
    {
        Raise(nameof(IsBusy));
        Raise(nameof(IsWriting));
        StateChanged?.Invoke();
    }
}
