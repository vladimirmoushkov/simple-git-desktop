namespace GitWorktreeClient.Workspace.Dialogs;

/// <summary>
/// "Delete worktree orchard-hotfix?": a message and the exact target the action applies to (path, branch, commit),
/// shown on its own line so it cannot be misread. A destructive confirmation never defaults to its action.
/// </summary>
public sealed class ConfirmationDialog : DialogViewModel
{
    public ConfirmationDialog(string title, string message, string? target, string primaryText, bool destructive)
        : base(title)
    {
        Message = message;
        Target = target;
        PrimaryText = primaryText;
        IsDestructive = destructive;
    }

    public string Message { get; }

    /// <summary>The exact thing affected, in monospace (a path, a branch name, a commit).</summary>
    public string? Target { get; }

    public bool HasTarget => !string.IsNullOrEmpty(Target);
}

/// <summary>A message with an optional expandable details section (full Git output). One button: Close.</summary>
public sealed class MessageDialog : DialogViewModel
{
    private bool _showDetails;

    public MessageDialog(string title, string message, string? details = null, bool isError = false) : base(title)
    {
        Message = message;
        Details = string.IsNullOrWhiteSpace(details) || details.Trim() == message.Trim() ? null : details.Trim();
        IsError = isError;
        PrimaryText = "Close";
        CancelText = null;
        Width = Details != null ? 560 : 440;
    }

    public string Message { get; }
    public string? Details { get; }
    public bool HasDetails => Details != null;
    public bool IsError { get; }

    public bool ShowDetails { get => _showDetails; set => Set(ref _showDetails, value); }

    public void ToggleDetails() => ShowDetails = !ShowDetails;
}
