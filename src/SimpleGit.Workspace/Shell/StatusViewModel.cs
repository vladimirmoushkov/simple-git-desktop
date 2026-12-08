using System.ComponentModel;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Threading;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Shell;

public enum StatusMode { Idle, Busy, Error }

/// <summary>A quiet button after the status row's notice ("Undo"): its text, tooltip and what pressing it does.</summary>
public sealed class StatusNoticeButton(OperationTracker tracker, NoticeAction action)
{
    public string Label => action.Label;
    public string? Tooltip => action.Tooltip;

    /// <summary>Clears the notice, then runs the action.</summary>
    public void Run() => tracker.RunNoticeAction(action);
}

/// <summary>
/// The status row: the checkout path while idle; spinner, operation text, determinate progress and Cancel during
/// work (only after 150 ms); the error with Details until dismissed or the next operation. <see cref="Announcement"/>
/// is the text a screen reader hears (polite live region). UI thread.
/// </summary>
public sealed class StatusViewModel : ObservableObject
{
    private readonly OperationTracker _tracker;
    private readonly WorkspaceController _workspace;
    private Operation? _observed;
    private StatusMode _mode;
    private IReadOnlyList<StatusNoticeButton> _noticeButtons = [];

    public StatusViewModel(OperationTracker tracker, WorkspaceController workspace, CommandRegistry commands)
    {
        _tracker = tracker;
        _workspace = workspace;
        Cancel = commands[WorkspaceCommands.CancelOperation];
        Details = commands[WorkspaceCommands.ShowErrorDetails];
        Dismiss = commands[WorkspaceCommands.DismissError];
        OpenFolder = commands[WorkspaceCommands.OpenFolder];
        OpenTerminal = commands[WorkspaceCommands.OpenTerminal];
        tracker.PropertyChanged += OnTrackerChanged;
        workspace.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(WorkspaceController.Session))
            {
                RaiseText();
                Raise(nameof(ShowBack));
                Raise(nameof(BackText));
            }
        };
        Update();
    }

    /// <summary>
    /// An open submodule: "‹ Back to platform" follows the idle text (the superproject opens again). Shown with the path
    /// or a notice, not while Git works or an error shows.
    /// </summary>
    public bool ShowBack => _mode == StatusMode.Idle && _workspace.Session?.Superproject != null;

    /// <summary>"Back to platform".</summary>
    public string BackText => _workspace.Session?.Superproject is { } superproject ? $"Back to {superproject.Name}" : "Back";

    public AppCommand Cancel { get; }
    public AppCommand Details { get; }
    public AppCommand Dismiss { get; }
    public AppCommand OpenFolder { get; }
    public AppCommand OpenTerminal { get; }

    public StatusMode Mode
    {
        get => _mode;
        private set
        {
            if (!Set(ref _mode, value))
                return;
            Raise(nameof(IsIdle));
            Raise(nameof(IsBusy));
            Raise(nameof(IsError));
            Raise(nameof(HasNoticeButtons));
            Raise(nameof(ShowBack));
        }
    }

    public bool IsIdle => _mode == StatusMode.Idle;
    public bool IsBusy => _mode == StatusMode.Busy;
    public bool IsError => _mode == StatusMode.Error;

    /// <summary>
    /// Idle text: a notice ("Cancelled"); during a merge, rebase or revert "{Operation}. Continue in Terminal." (R32,
    /// PARITY §5; a cherry-pick has its banner with Continue, Skip and Abort instead); else the checkout path, or a prompt
    /// when nothing is open.
    /// </summary>
    public string IdleText => _tracker.Notice ?? _workspace.Session switch
    {
        { Status.Operation: Core.GitRepository.CherryPickInProgress } session => session.CheckoutPath,
        { Status.Operation: { } operation } => $"{operation}. Continue in Terminal.",
        { } session => session.CheckoutPath,
        null => "No repository is open"
    };

    public string BusyText => _observed?.Text ?? "";
    public bool HasProgress => _observed?.Progress != null;
    /// <summary>Determinate progress, 0–100.</summary>
    public double ProgressValue => (_observed?.Progress ?? 0) * 100;
    public string ProgressPercent => _observed?.ProgressPercent ?? "";
    public bool CanCancel => _observed?.CanCancel == true;

    /// <summary>The quiet buttons after the notice, shown only while the idle text is that notice.</summary>
    public IReadOnlyList<StatusNoticeButton> NoticeButtons => _noticeButtons;

    public bool HasNoticeButtons => _mode == StatusMode.Idle && _tracker.Notice != null && _noticeButtons.Count > 0;

    public string ErrorText => _tracker.Error?.Summary ?? "";
    public string ErrorTooltip => _tracker.Error?.Details ?? "";

    /// <summary>What assistive technology announces when it changes.</summary>
    public string Announcement => _mode switch
    {
        StatusMode.Busy => BusyText,
        StatusMode.Error => $"Error: {ErrorText}",
        _ => _tracker.Notice is { } notice && _noticeButtons.Count > 0
            ? $"{notice} ({string.Join(", ", _noticeButtons.Select(button => button.Label))})"
            : _tracker.Notice ?? ""
    };

    private void OnTrackerChanged(object? sender, PropertyChangedEventArgs e)
    {
        switch (e.PropertyName)
        {
            case nameof(OperationTracker.Current):
            case nameof(OperationTracker.IsProgressVisible):
            case nameof(OperationTracker.Error):
            case nameof(OperationTracker.IsBusy):
                Update();
                break;
            case nameof(OperationTracker.Notice):
                RaiseText();
                break;
            case nameof(OperationTracker.NoticeActions):
                _noticeButtons = _tracker.NoticeActions.Select(action => new StatusNoticeButton(_tracker, action)).ToArray();
                Raise(nameof(NoticeButtons));
                RaiseText();
                break;
        }
    }

    private void Update()
    {
        var current = _tracker.Current;
        if (!ReferenceEquals(current, _observed))
        {
            if (_observed != null)
                _observed.PropertyChanged -= OnOperationChanged;
            _observed = current;
            if (current != null)
                current.PropertyChanged += OnOperationChanged;
        }
        var busy = current != null && _tracker.IsProgressVisible && current.IsRunning;
        Mode = _tracker.Error != null && (!busy || current!.Options.Background) ? StatusMode.Error
            : busy ? StatusMode.Busy
            : StatusMode.Idle;
        RaiseOperation();
        Raise(nameof(ErrorText));
        Raise(nameof(ErrorTooltip));
        RaiseText();
    }

    private void OnOperationChanged(object? sender, PropertyChangedEventArgs e) => RaiseOperation();

    private void RaiseOperation()
    {
        Raise(nameof(BusyText));
        Raise(nameof(HasProgress));
        Raise(nameof(ProgressValue));
        Raise(nameof(ProgressPercent));
        Raise(nameof(CanCancel));
        Raise(nameof(Announcement));
        Cancel.Refresh();
    }

    private void RaiseText()
    {
        Raise(nameof(IdleText));
        Raise(nameof(HasNoticeButtons));
        Raise(nameof(Announcement));
    }
}
