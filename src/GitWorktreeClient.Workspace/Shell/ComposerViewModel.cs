using GitWorktreeClient.Workspace.Commands;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Shell;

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
