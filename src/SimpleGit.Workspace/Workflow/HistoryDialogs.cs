using SimpleGit.Core;
using SimpleGit.Workspace.Dialogs;

namespace SimpleGit.Workspace.Workflow;

/// <summary>
/// "Squash 3 commits": the exact range (oldest and newest short IDs, the count, the branch), the commits it replaces,
/// and the combined message (oldest first, separated by blank lines) to edit. The primary button needs a message.
/// </summary>
public sealed class SquashDialog : DialogViewModel
{
    /// <summary>The footer note when the full messages arrive after the user edited the field.</summary>
    public const string EditsKept = "Full messages loaded; your edits are kept.";

    /// <summary>The footer note when the full messages could not be read.</summary>
    public const string SubjectsKept = "The full messages could not be read; the message keeps the subjects.";

    private string _message;
    // The text the dialog itself put in the field: the user edited it when the field holds anything else.
    private string _filled;

    /// <summary>
    /// Opens at once on the subjects History already shows (oldest first, as the full messages will be);
    /// <see cref="MessagesLoaded"/> brings the full messages.
    /// </summary>
    public SquashDialog(SquashPlan plan) : this(plan, plan.OldestFirst.Select(commit => commit.Subject).ToArray()) { }

    public SquashDialog(SquashPlan plan, IReadOnlyList<string> messagesOldestFirst) : base($"Squash {plan.OldestFirst.Count} commits")
    {
        Plan = plan;
        _message = _filled = Combine(messagesOldestFirst);
        Subtitle = $"They become one commit on {plan.Branch}. Later commits are kept on top of it.";
        PrimaryText = "Squash commits";
        Width = 600;
        Commits = plan.OldestFirst.Reverse().Select(commit => new SquashedCommit(commit.ShortId, commit.Subject)).ToArray();
    }

    public SquashPlan Plan { get; }

    /// <summary>The exact range, for the target line ("a1b2c3d4 … e5f6a7b8 (3 commits) on main").</summary>
    public string RangeText => Plan.RangeText;

    /// <summary>The commits being replaced, newest first as History lists them.</summary>
    public IReadOnlyList<SquashedCommit> Commits { get; }

    public string Message
    {
        get => _message;
        set
        {
            if (Set(ref _message, value ?? ""))
            {
                Error = null;
                RaiseCanAccept();
                Raise(nameof(MessageHint));
            }
        }
    }

    public string MessageHint => string.IsNullOrWhiteSpace(_message)
        ? "Enter a commit message before applying the squash."
        : "The first line becomes the subject.";

    public bool MessageMissing => string.IsNullOrWhiteSpace(_message);

    public override bool CanAccept => base.CanAccept && !string.IsNullOrWhiteSpace(_message);

    /// <summary>The user changed the text the dialog put in the message field.</summary>
    public bool IsEdited => !string.Equals(_message, _filled, StringComparison.Ordinal);

    /// <summary>
    /// The full messages arrived behind the open dialog: they replace the subjects unless the user has edited the field;
    /// then the user's text stays and the footer says the messages loaded.
    /// </summary>
    public void MessagesLoaded(IReadOnlyList<string> messagesOldestFirst)
    {
        if (IsEdited)
        {
            LoadingText = EditsKept;
            return;
        }
        _filled = Combine(messagesOldestFirst);
        Message = _filled;
    }

    /// <summary>The full messages could not be read: the field keeps what it has and the footer says so.</summary>
    public void MessagesFailed() => LoadingText = SubjectsKept;

    /// <summary>Messages oldest first, each without trailing blanks, empty ones dropped, separated by a blank line.</summary>
    public static string Combine(IEnumerable<string> messagesOldestFirst) =>
        string.Join("\n\n", messagesOldestFirst.Select(message => message.TrimEnd()).Where(message => message.Length > 0));
}

public sealed record SquashedCommit(string ShortId, string Subject);

/// <summary>
/// "Undo the latest commit?": names the commit and the branch, and says where the changes go. Moving the branch is
/// not the default: Enter and the initial focus are on Cancel (R32's default).
/// </summary>
public sealed class UndoCommitDialog : DialogViewModel
{
    /// <param name="explanation">Where the changes go when the caller knows it (the composer knows the index); else the general rule.</param>
    /// <param name="keepsDraft">
    /// A draft is in the commit message box: it stays and the undone commit's message is not restored (PARITY §6), so the
    /// dialog says that instead of promising the message back.
    /// </param>
    public UndoCommitDialog(Commit commit, string branch, string? explanation = null, bool keepsDraft = false) : base("Undo the latest commit?")
    {
        Commit = commit;
        Branch = branch;
        _explanation = explanation;
        KeepsDraft = keepsDraft;
        Subtitle = $"{branch} moves back to the commit before it.";
        PrimaryText = "Undo commit";
        IsDestructive = true;
    }

    public Commit Commit { get; }
    public string Branch { get; }
    public string Target => $"{Commit.ShortId}  {Commit.Subject}";

    private readonly string? _explanation;

    public bool KeepsDraft { get; }

    /// <summary>What happens to the undone commit's message, by whether a draft is in the box when the dialog opens.</summary>
    public static string MessageLine(bool keepsDraft) => keepsDraft
        ? "The draft in the commit message box stays; the undone commit's message is not restored."
        : "The message goes back to the commit message box.";

    public string Explanation => (_explanation ??
        "The changes stay in this checkout. Git keeps them staged when the index already contains staged changes; " +
        "otherwise they become unstaged changes.") + " " + MessageLine(KeepsDraft);
}
