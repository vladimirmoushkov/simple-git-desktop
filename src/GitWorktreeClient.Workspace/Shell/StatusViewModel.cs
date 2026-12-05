using System.ComponentModel;
using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Operations;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Shell;

public enum StatusMode { Idle, Busy, Error }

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
                RaiseText();
        };
        Update();
    }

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
        }
    }

    public bool IsIdle => _mode == StatusMode.Idle;
    public bool IsBusy => _mode == StatusMode.Busy;
    public bool IsError => _mode == StatusMode.Error;

    /// <summary>Idle text: a notice ("Cancelled"), the checkout path, or a prompt when nothing is open.</summary>
    public string IdleText => _tracker.Notice ?? _workspace.Session?.CheckoutPath ?? "No repository is open";

    public string BusyText => _observed?.Text ?? "";
    public bool HasProgress => _observed?.Progress != null;
    /// <summary>Determinate progress, 0–100.</summary>
    public double ProgressValue => (_observed?.Progress ?? 0) * 100;
    public string ProgressPercent => _observed?.ProgressPercent ?? "";
    public bool CanCancel => _observed?.CanCancel == true;

    public string ErrorText => _tracker.Error?.Summary ?? "";
    public string ErrorTooltip => _tracker.Error?.Details ?? "";

    /// <summary>What assistive technology announces when it changes.</summary>
    public string Announcement => _mode switch
    {
        StatusMode.Busy => BusyText,
        StatusMode.Error => $"Error: {ErrorText}",
        _ => _tracker.Notice ?? ""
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
        Raise(nameof(Announcement));
    }
}

/// <summary>
/// The commit composer: message, identity chip, Commit button and the unpushed-commit strip. The shell provides the
/// layout and states; committing, identities and the expanded editor are the changes feature's (stubs for now).
/// </summary>
public sealed class ComposerViewModel : ObservableObject
{
    private readonly ChangesWorkflow _changes;
    private string _message = "";

    public ComposerViewModel(ChangesWorkflow changes, CommandRegistry commands)
    {
        _changes = changes;
        Commit = commands[ChangesCommands.Commit];
        Expand = commands[ChangesCommands.ExpandEditor];
        ChooseIdentity = commands[ChangesCommands.ChooseIdentity];
        UndoLastCommit = commands[ChangesCommands.UndoLastCommit];
        changes.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(ChangesWorkflow.Staged))
                Raise(nameof(CommitText));
        };
    }

    public AppCommand Commit { get; }
    public AppCommand Expand { get; }
    public AppCommand ChooseIdentity { get; }
    public AppCommand UndoLastCommit { get; }

    public string Message { get => _message; set => Set(ref _message, value ?? ""); }

    public string CommitText => _changes.Staged.Count switch
    {
        0 => "Commit",
        1 => "Commit 1 file",
        var count => $"Commit {count:N0} files"
    };

    /// <summary>The identity the next commit uses (the changes feature resolves it).</summary>
    public string IdentityText { get; set; } = "Git identity";

    /// <summary>The newest unpushed commit, shown in a strip with Undo (null hides the strip).</summary>
    public CommitItem? PendingCommit { get; set; }
    public bool HasPendingCommit => PendingCommit != null;
}
