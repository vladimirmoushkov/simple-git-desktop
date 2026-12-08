using SimpleGit.Core;
using SimpleGit.Workspace.Dialogs;

namespace SimpleGit.Workspace.Workflow;

/// <summary>One numbered row of the cherry-pick dialog: "1  Log the sensor that timed out  2b6e0c95 · Sam Lee".</summary>
public sealed record PickedCommit(int Number, string Id, string ShortId, string Subject, string Author)
{
    public string Meta => $"{ShortId} · {Author}";
    public string AccessibleName => $"{Number}. {Subject}, {ShortId}, {Author}";
    public override string ToString() => AccessibleName;
}

/// <summary>The parent a merge commit is compared with (<c>-m n</c>): "Parent 1 · Release 1.4.0".</summary>
public sealed record MergeParentChoice(int Number, string Label)
{
    public override string ToString() => Label;
}

/// <summary>
/// "Cherry-pick 2 commits to feature/heat-wave": the commits in the order they are applied (oldest first), the selected
/// ones left out because the branch has them, how each copy is traced back, the options behind a collapsed "Options"
/// link, the exact command line, and Cancel and the primary button.
/// <para>
/// Recording the source (<c>-x</c>) is on in every new dialog: turning it off is the deliberate extra step, it shows why
/// that is risky, and it is never remembered. Uncommitted changes are offered the stash, as switching branches does.
/// </para>
/// </summary>
public sealed class CherryPickDialog : DialogViewModel
{
    public const string RecordHint = "Adds “(cherry picked from commit …)” to each message. Recommended.";
    public const string NoCommitHint = "Leaves them in Staged so you can edit before committing.";
    public const string NoMergeNote = "Merge commits: none selected, so no parent to choose.";

    private readonly IReadOnlyList<Commit> _merges;
    private bool _recordOrigin = true;
    private bool _noCommit;
    private bool _optionsExpanded;
    private MergeParentChoice? _selectedParent;
    private IReadOnlyList<MergeParentChoice> _parentChoices;

    /// <param name="changedFiles">Uncommitted changed files in the checkout (untracked ones count), from the last status.</param>
    /// <param name="hasStaged">Some of them are staged: Git refuses to commit a cherry-pick over them.</param>
    public CherryPickDialog(CherryPickPlan plan, int changedFiles = 0, bool hasStaged = false)
        : base($"Cherry-pick {plan.CountText} to {plan.Target}")
    {
        Plan = plan;
        ChangedFiles = changedFiles;
        HasStaged = hasStaged;
        Width = 600;
        Subtitle = plan.OldestFirst.Count == 1
            ? $"From {plan.Source} · applied as a new commit"
            : $"From {plan.Source} · applied oldest first, each as a new commit";
        Commits = plan.OldestFirst.Select((commit, index) =>
            new PickedCommit(index + 1, commit.Id, commit.ShortId, commit.Subject.Length > 0 ? commit.Subject : "(no message)", commit.Author)).ToArray();
        _merges = plan.OldestFirst.Where(commit => commit.Parents.Count > 1).ToArray();
        var parents = _merges.Count == 0 ? 0 : _merges.Max(commit => commit.Parents.Count);
        _parentChoices = Enumerable.Range(1, parents).Select(number => new MergeParentChoice(number, ParentLabel(number, null))).ToArray();
        _selectedParent = _parentChoices.FirstOrDefault();
        Refresh();
    }

    public CherryPickPlan Plan { get; }

    /// <summary>The commits in the order Git applies them, numbered from 1.</summary>
    public IReadOnlyList<PickedCommit> Commits { get; }

    /// <summary>"1 selected commit is already on feature/x and is left out: “Subject”." Null when none was.</summary>
    public string? AlreadyThereNote => Plan.AlreadyThere.Count switch
    {
        0 => null,
        1 => $"1 selected commit is already on {Plan.Target} and is left out: “{Plan.AlreadyThere[0].Subject}”.",
        var count => $"{count:N0} selected commits are already on {Plan.Target} and are left out."
    };

    public bool HasAlreadyThere => AlreadyThereNote != null;

    /// <summary>The line under the list: how each copy can be traced back, or that it can't.</summary>
    public string TraceText => _noCommit
        ? "The changes go to Staged without a commit; you write the commit message."
        : _recordOrigin
            ? $"Each new commit ends with “(cherry picked from commit {Commits[0].ShortId}…)”, so it can be traced back."
            : "The new commits will not say where they came from.";

    /// <summary>The options are shown (the link reads "Options" with a chevron that turns).</summary>
    public bool OptionsExpanded
    {
        get => _optionsExpanded;
        set { if (Set(ref _optionsExpanded, value)) Raise(nameof(OptionsLabel)); }
    }

    /// <summary>"Options", or "Options (source not recorded)" while -x is off and the options are collapsed.</summary>
    public string OptionsLabel => !_optionsExpanded && !_recordOrigin ? "Options (source not recorded)" : "Options";

    /// <summary><c>-x</c>: on in every new dialog.</summary>
    public bool RecordOrigin
    {
        get => _recordOrigin;
        set { if (Set(ref _recordOrigin, value)) Refresh(); }
    }

    public bool ShowRecordWarning => !_recordOrigin;

    public string RecordWarning =>
        $"Nothing will link the copies to the originals, so a later merge of {Plan.Source} can bring the same change twice and History " +
        "can't show where it came from. Turn this off only when the originals are never published.";

    /// <summary><c>--no-commit</c>: the changes are staged, nothing is committed.</summary>
    public bool NoCommit
    {
        get => _noCommit;
        set { if (Set(ref _noCommit, value)) Refresh(); }
    }

    /// <summary>A merge commit is selected: its parent is chosen (<c>-m</c>, the first parent by default).</summary>
    public bool HasMerge => _merges.Count > 0;

    public IReadOnlyList<MergeParentChoice> ParentChoices { get => _parentChoices; private set => Set(ref _parentChoices, value); }

    public MergeParentChoice? SelectedParent
    {
        get => _selectedParent;
        set
        {
            if (value != null && Set(ref _selectedParent, value))
                Refresh();
        }
    }

    /// <summary>"Compare each merge commit with" (one merge) or the same for several, above the parent choice.</summary>
    public string ParentPrompt => _merges.Count == 1
        ? $"{_merges[0].ShortId} is a merge commit. Apply its changes compared with:"
        : $"{_merges.Count:N0} merge commits are selected. Apply each one's changes compared with:";

    /// <summary>A parent other than the first applies to every commit, and ordinary commits have only one.</summary>
    public string? ParentProblem => _selectedParent is { Number: > 1 } parent && Plan.OldestFirst.Any(commit => commit.Parents.Count < parent.Number)
        ? $"Parent {parent.Number} applies to every commit, and not every selected commit has one. Cherry-pick the merge commit on its own."
        : null;

    public bool HasParentProblem => ParentProblem != null;

    // ------------------------------------------------------------------ uncommitted changes

    public int ChangedFiles { get; }
    public bool HasStaged { get; }
    public bool HasChanges => ChangedFiles > 0;

    /// <summary>The changes can stay (the "Keep changes" button): Git refuses to commit a cherry-pick over staged changes.</summary>
    public bool CanKeepChanges => HasChanges && (!HasStaged || _noCommit);

    /// <summary>What happens to the uncommitted changes, above the command line; null for a clean checkout.</summary>
    public string? ChangesNote => !HasChanges ? null
        : CanKeepChanges
            ? $"{FilesText} uncommitted on {Plan.Target}. Stash {Them} so the cherry-pick starts clean, or keep {Them} if the commits don't touch {Them}."
            : ChangedFiles == 1
                ? $"{FilesText} uncommitted on {Plan.Target}, staged. Git cherry-picks only over a clean index, so it is stashed first."
                : $"{FilesText} uncommitted on {Plan.Target}, some of them staged. Git cherry-picks only over a clean index, so they are stashed first.";

    private string Them => ChangedFiles == 1 ? "it" : "them";

    private string FilesText => ChangedFiles == 1 ? "1 changed file" : $"{ChangedFiles:N0} changed files";

    /// <summary>Accepted with the primary button while there were changes: stash them first.</summary>
    public bool StashFirst => HasChanges && !ChoseSecondary;

    // ------------------------------------------------------------------ the command

    public CherryPickOptions Options => new(_recordOrigin, _noCommit, HasMerge ? _selectedParent?.Number ?? 1 : null);

    /// <summary>The exact command, with 8-character IDs: <c>git cherry-pick -x 2b6e0c95 7f3a9b21</c>.</summary>
    public string CommandLine => string.Join(' ', new[] { "git", "cherry-pick" }.Concat(Options.Arguments).Concat(Commits.Select(commit => commit.ShortId)));

    public override bool CanAccept => base.CanAccept && !HasParentProblem;

    /// <summary>The subjects of the first merge commit's parents arrived (the choices name them).</summary>
    public void ParentsLoaded(IReadOnlyList<string> subjects)
    {
        var selected = _selectedParent?.Number ?? 1;
        ParentChoices = _parentChoices.Select(choice => choice with
        {
            Label = ParentLabel(choice.Number, choice.Number - 1 < subjects.Count ? subjects[choice.Number - 1] : null)
        }).ToArray();
        _selectedParent = _parentChoices.FirstOrDefault(choice => choice.Number == selected);
        Raise(nameof(SelectedParent));
    }

    private string ParentLabel(int number, string? subject)
    {
        var first = _merges.Count > 0 && number - 1 < _merges[0].Parents.Count ? _merges[0].Parents[number - 1] : null;
        var name = number == 1 ? "Parent 1 (mainline)" : $"Parent {number}";
        return subject is { Length: > 0 } ? $"{name} · {subject}"
            : first != null ? $"{name} · {first[..Math.Min(8, first.Length)]}" : name;
    }

    private void Refresh()
    {
        var count = Plan.CountText;
        var verb = _noCommit ? "Stage" : "Cherry-pick";
        PrimaryText = HasChanges ? $"Stash and {verb.ToLowerInvariant()} {count}" : $"{verb} {count}";
        SecondaryText = CanKeepChanges ? "Keep changes" : null;
        Raise(nameof(TraceText));
        Raise(nameof(OptionsLabel));
        Raise(nameof(ShowRecordWarning));
        Raise(nameof(CommandLine));
        Raise(nameof(Options));
        Raise(nameof(ParentProblem));
        Raise(nameof(HasParentProblem));
        Raise(nameof(CanKeepChanges));
        Raise(nameof(ChangesNote));
        RaiseCanAccept();
    }
}
